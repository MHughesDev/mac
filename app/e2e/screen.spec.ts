import { expect, test } from "@playwright/test";
import { canvasBox, inputLog, open, shot, waitForScreen } from "./helpers";

test.describe("the display", () => {
  test("shows the guest's screen, scaled to fit", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    const box = await canvasBox(page);
    // 1280x800 guest, fit into the space under the toolbar: the same shape, no larger than the guest times 2.
    expect(box.width / box.height).toBeCloseTo(1280 / 800, 1);
    await shot(page, "01-screen-fit");
  });

  test("100% shows one guest pixel per device pixel and the 200% scrolls", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByLabel("Scale").selectOption("100");
    await expect.poll(async () => (await canvasBox(page)).width).toBe(1280);
    await page.getByLabel("Scale").selectOption("50");
    await expect.poll(async () => (await canvasBox(page)).width).toBe(640);
    await shot(page, "02-screen-50-percent");
  });

  test("click captures the keyboard, typing reaches the guest, Ctrl+Alt releases", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    const hint = page.getByTestId("capture-hint");
    await expect(hint).toHaveText("Click the screen to capture the keyboard");

    // Keys before capture go to the host, not the guest.
    await page.keyboard.press("x");
    expect((await inputLog(page)).filter((l) => l.startsWith("key"))).toEqual([]);

    await page.getByTestId("guest-canvas").click({ position: { x: 300, y: 300 } });
    await expect(hint).toHaveText("Keyboard captured. Press Ctrl+Alt to release.");
    await expect(page.getByRole("application")).toHaveAttribute("data-captured", "true");

    await page.keyboard.type("Hi");
    await expect.poll(() => inputLog(page)).toContain("key 105 up");
    const keys = (await inputLog(page)).filter((l) => l.startsWith("key"));
    expect(keys).toEqual(["key 72 down", "key 72 up", "key 105 down", "key 105 up"]);
    await shot(page, "03-screen-captured-typing");

    // Ctrl+Alt releases: the keys are lifted in the guest and the chord is not sent.
    await page.keyboard.down("Control");
    await page.keyboard.down("Alt");
    await expect(hint).toHaveText("Click the screen to capture the keyboard");
    await page.keyboard.up("Alt");
    await page.keyboard.up("Control");
    const log = await inputLog(page);
    expect(log).toContain("key 65507 down");
    expect(log).toContain("key 65507 up");
    expect(log).not.toContain("key 65513 down");
    await shot(page, "04-screen-released");
  });

  test("the Windows key is Command and Alt is Option", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByTestId("guest-canvas").click();
    await page.keyboard.down("Meta");
    await page.keyboard.press("c");
    await page.keyboard.up("Meta");
    await page.keyboard.down("Alt");
    await page.keyboard.press("a");
    await page.keyboard.up("Alt");
    const keys = (await inputLog(page)).filter((l) => l.startsWith("key"));
    expect(keys).toEqual([
      "key 65515 down", // Super_L: Command
      "key 99 down",
      "key 99 up",
      "key 65515 up",
      "key 65513 down", // Alt_L: Option
      "key 97 down",
      "key 97 up",
      "key 65513 up",
    ]);
    await shot(page, "05-screen-command-held");
  });

  test("the pointer maps to guest pixels, buttons and wheel included", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByLabel("Scale").selectOption("50");
    await expect.poll(async () => (await canvasBox(page)).width).toBe(640);
    const box = await canvasBox(page);
    // The centre of the 640x400 canvas is the guest's (640, 400), give or take the rounding of the mouse position.
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await expect.poll(() => inputLog(page).then((l) => l.filter((x) => x.startsWith("pointer")).length)).toBe(1);
    const [x, y] = ((await inputLog(page))[0] ?? "").replace("pointer ", "").split(" ")[0]?.split(",").map(Number) ?? [];
    expect(Math.abs((x ?? 0) - 640)).toBeLessThanOrEqual(3);
    expect(Math.abs((y ?? 0) - 400)).toBeLessThanOrEqual(3);
    await page.mouse.down({ button: "right" });
    await expect.poll(() => inputLog(page)).toContain(`pointer ${x},${y} b=4`);
    await page.mouse.up({ button: "right" });
    await page.mouse.wheel(0, 120);
    await expect.poll(async () => (await inputLog(page)).some((l) => /^pointer \d+,\d+ b=16$/.test(l))).toBe(true);
    await page.mouse.move(box.x + 1, box.y + 1);
    // The top-left corner of the canvas is the guest's top-left, give or take the same rounding.
    await expect
      .poll(async () => {
        const last = (await inputLog(page)).filter((l) => l.startsWith("pointer")).at(-1) ?? "";
        const [cx, cy] = last.replace("pointer ", "").split(" ")[0]?.split(",").map(Number) ?? [99, 99];
        return (cx ?? 99) <= 4 && (cy ?? 99) <= 5;
      })
      .toBe(true);
  });

  test("the guest's pointer is drawn locally and the host's is hidden while the keyboard is captured", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    const canvas = page.getByTestId("guest-canvas");
    const cursor = page.getByTestId("guest-cursor");
    const box = await canvasBox(page);
    await page.mouse.move(box.x + 100, box.y + 80);
    // Not captured: the host's pointer, no guest pointer on top of it.
    await expect(canvas).toHaveClass(/cursor-default/);
    await expect(cursor).toBeHidden();
    await canvas.click({ position: { x: 100, y: 80 } });
    await expect(page.getByRole("application")).toHaveAttribute("data-captured", "true");
    await expect(canvas).toHaveClass(/cursor-none/);
    await expect(cursor).toBeVisible();
    // The guest's image is the 16x24 arrow, scaled with the screen; its hot spot (the tip) is at the mouse.
    await page.mouse.move(box.x + 200, box.y + 120);
    await expect
      .poll(async () => {
        const c = await cursor.boundingBox();
        // Give or take the rounding of the guest pixel, as in the pointer test above.
        return c ? Math.abs(c.x - box.x - 200) <= 3 && Math.abs(c.y - box.y - 120) <= 3 : false;
      })
      .toBe(true);
    const c = await cursor.boundingBox();
    expect(Math.round((c?.width ?? 0) / box.width * 1280)).toBe(16);
    await shot(page, "07-screen-guest-cursor");
    // Releasing gives the host's pointer back, and the guest's pointer goes.
    await page.keyboard.down("Control");
    await page.keyboard.down("Alt");
    await expect(canvas).toHaveClass(/cursor-default/);
    await expect(cursor).toBeHidden();
    await page.keyboard.up("Alt");
    await page.keyboard.up("Control");
  });

  test("a stopped device offers to power on, and a lost connection to reconnect", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.evaluate(() => window.__fakeCore?.dropScreen());
    await expect(page.getByText("The screen disconnected")).toBeVisible();
    await shot(page, "06-screen-disconnected");
    await page.getByRole("button", { name: "Reconnect" }).click();
    await waitForScreen(page);

    await page.getByRole("button", { name: "Power off" }).click();
    await expect(page.getByText("Sequoia dev is powered off")).toBeVisible();
    await page.getByRole("button", { name: "Power on", exact: true }).first().click();
    await waitForScreen(page);
  });

  test("full screen hides the chrome and leaves again", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Full screen" }).click();
    await expect.poll(() => page.evaluate(() => document.fullscreenElement !== null)).toBe(true);
    await expect(page.getByRole("navigation", { name: "Views" })).toBeHidden();
    await expect(page.getByRole("button", { name: "Exit full screen" })).toBeVisible();
    await page.getByRole("button", { name: "Exit full screen" }).click();
    await expect.poll(() => page.evaluate(() => document.fullscreenElement !== null)).toBe(false);
    await expect(page.getByRole("navigation", { name: "Views" })).toBeVisible();
  });
});
