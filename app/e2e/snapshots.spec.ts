import { expect, test } from "@playwright/test";
import { open, waitForScreen } from "./helpers";

test("a pending snapshot list and a draft name stay with the original Mac", async ({ page }) => {
  await open(page);
  await waitForScreen(page);
  await page.evaluate(() => {
    const core = window.__fakeCore!;
    const original = core.devices().find((d) => d.spec.name === "Sequoia dev")!;
    core.beforeSnapshotReply = async (id) => {
      if (id !== original.id) return;
      await new Promise<void>((resolve) => {
        Object.assign(window, { releaseSnapshotList: resolve });
      });
    };
  });

  const snapshots = page.getByRole("button", { name: "Snapshots" });
  const panel = page.getByRole("region", { name: "Snapshots" });
  await snapshots.click();
  await expect(panel.getByText("Loading snapshots…")).toBeVisible();
  await page.waitForFunction(() => "releaseSnapshotList" in window);
  await panel.getByLabel("Snapshot name").fill("Sequoia only");
  await page.getByRole("combobox", { name: "Device" }).selectOption({ label: "Sonoma test (stopped)" });
  await expect(panel).toBeHidden();
  await snapshots.click();
  await expect(panel.getByLabel("Snapshot name")).toHaveValue("");
  await expect(panel.getByText("No snapshots yet.")).toBeVisible();

  // Return Sequoia's clean snapshot after Sonoma's empty list has rendered.
  await page.evaluate(async () => {
    (window as Window & { releaseSnapshotList(): void }).releaseSnapshotList();
    await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  });
  await expect(panel.getByText("No snapshots yet.")).toBeVisible();
  await expect(panel.getByRole("button", { name: /Restore|Delete snapshot/ })).toHaveCount(0);
});

test("a failed snapshot read is distinct from an empty list and can recover", async ({ page }) => {
  await open(page);
  await waitForScreen(page);
  await page.evaluate(() => {
    const core = window.__fakeCore!;
    core.beforeSnapshotReply = async () => {
      core.beforeSnapshotReply = undefined;
      throw new Error("List unavailable");
    };
  });
  await page.getByRole("button", { name: "Snapshots" }).click();
  const panel = page.getByRole("region", { name: "Snapshots" });
  await expect(panel.getByRole("alert")).toContainText("Could not load snapshots");
  await expect(panel.getByText("No snapshots yet.")).toHaveCount(0);
  await expect(panel.getByRole("button", { name: "Restore clean" })).toBeVisible();
  await expect(panel.getByRole("alert")).toHaveCount(0);
});
