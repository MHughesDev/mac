"""End-to-end control evidence using the real, locally built Tasks tool."""

import asyncio
import unittest

from orbit.tasks_demo import launch


class DemoTests(unittest.IsolatedAsyncioTestCase):
    async def test_consent(self):
        now = 100
        async with launch(headless=True, clock=lambda: now) as demo:
            a, b = (demo.tasks[key].page for key in ("a", "b"))
            cmd = demo.command
            rows = ".task-list label"
            self.assertNotEqual(demo.tasks["a"].panel, demo.tasks["b"].panel)
            self.assertEqual(await cmd("queue a unauthorized"), "denied")
            for key in "ab":
                self.assertEqual(await cmd(f"grant {key} 30"), "ok")
                self.assertEqual(await cmd(f"queue {key} test {key}"), "queued")
            self.assertEqual(await cmd("takeover a"), "ok")
            self.assertEqual(await cmd("grant a 30"), "denied")
            self.assertEqual(await cmd("dispatch a"), "rejected")
            self.assertEqual(await cmd("dispatch b"), "saved")
            self.assertEqual(await b.locator(rows).all_inner_texts(), ["test b"])
            self.assertEqual(await cmd("release a"), "ok")
            self.assertEqual(await cmd("queue a stale"), "denied")
            for action in ("revoke a", "expire", "pause"):
                self.assertEqual(await cmd("grant a 1"), "ok")
                self.assertEqual(await cmd("queue a blocked"), "queued")
                if action == "expire":
                    now += 1
                elif action == "pause":
                    self.assertEqual(await cmd("queue b blocked"), "queued")
                    await cmd("pause")
                    await cmd("resume")
                    self.assertEqual(await cmd("dispatch b"), "rejected")
                else:
                    await cmd(action)
                self.assertEqual(await cmd("dispatch a"), "rejected")
                self.assertEqual(await cmd("queue a stale"), "denied")
            self.assertEqual(await a.locator(rows).count(), 0)
            await cmd("grant a 30")
            await cmd("queue a <b>🍵</b>")
            self.assertEqual(await cmd("dispatch a"), "saved")
            for page, text in ((a, "<b>🍵</b>"), (b, "test b")):
                await page.reload()
                await page.wait_for_selector(rows)
                self.assertEqual(await page.locator(rows).all_inner_texts(), [text])
                self.assertFalse(await page.locator(".task-list b").count())
            await a.get_by_label("New task").fill("Human draft")
            await a.wait_for_selector('body[data-storage="saved"]')
            await cmd("queue a unwanted")
            self.assertEqual(await cmd("dispatch a"), "revoked")
            self.assertEqual(
                await a.get_by_label("New task").input_value(), "Human draft"
            )
            self.assertEqual(await cmd("queue a rejected"), "denied")
            self.assertEqual(await a.locator(rows).count(), 1)
            self.assertNotIn("blocked", str(demo.host.events))

    async def test_takeover_waits_for_inflight_and_timeout_terminates(self):
        async with launch(headless=True) as demo:
            cmd = demo.command
            await cmd("grant a 30")
            await cmd("queue a first")
            await cmd("queue a second")
            entered, release = asyncio.Event(), asyncio.Event()
            task = demo.tasks["a"]
            apply = task.apply

            async def slow(text):
                entered.set()
                await release.wait()
                return await apply(text)

            task.apply = slow
            inflight = asyncio.create_task(cmd("dispatch a"))
            await asyncio.wait_for(entered.wait(), 2)
            takeover = asyncio.create_task(cmd("takeover a"))
            await asyncio.sleep(0)
            self.assertFalse(takeover.done())
            release.set()
            self.assertEqual(await inflight, "saved")
            self.assertEqual(await takeover, "ok")
            self.assertEqual(await cmd("dispatch a"), "rejected")
            self.assertEqual(
                await task.page.locator(".task-list label").all_inner_texts(), ["first"]
            )

            await cmd("release a")
            await cmd("grant a 30")
            await cmd("queue a uncertain")
            release.clear()
            self.assertEqual(await cmd("dispatch a"), "stopped")
            self.assertTrue(task.page.is_closed())
            self.assertEqual(await cmd("grant a 30"), "denied")
            self.assertEqual(await cmd("grant b 30"), "ok")
            other = demo.tasks["b"].page
            await cmd("queue b hidden")
            await other.get_by_role("button", name="Notes", exact=True).click()
            self.assertEqual(await cmd("dispatch b"), "revoked")
            self.assertEqual(await other.locator(".task-list label").count(), 0)
