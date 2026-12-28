import { expect, test } from "@playwright/test";
import { inputLog, open, shot, waitForScreen } from "./helpers";

test.describe("the toolbar", () => {
  test("reset asks first", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Reset" }).click();
    const dialog = page.getByRole("dialog", { name: "Reset Sequoia dev?" });
    await expect(dialog).toBeVisible();
    await shot(page, "07-reset-confirm");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await page.getByRole("button", { name: "Reset" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Reset" }).click();
    await expect(page.getByTestId("toast")).toContainText("Sequoia dev was reset");
    await waitForScreen(page);
  });

  test("saves, lists, restores and deletes snapshots", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Snapshots" }).click();
    const panel = page.getByRole("region", { name: "Snapshots" });
    await expect(panel.getByText("clean")).toBeVisible();
    await panel.getByLabel("Snapshot name").fill("before upgrade");
    await panel.getByRole("button", { name: "Save" }).click();
    await expect(panel.getByRole("list", { name: "Saved snapshots" }).getByText("before upgrade")).toBeVisible();
    await shot(page, "08-snapshots");
    await panel.getByRole("button", { name: "Restore before upgrade" }).click();
    await expect(page.getByTestId("toast")).toContainText('Restored "before upgrade"');
    await waitForScreen(page);
    await page.getByRole("region", { name: "Snapshots" }).getByRole("button", { name: "Delete snapshot before upgrade" }).click();
    await expect(page.getByRole("region", { name: "Snapshots" }).getByText("before upgrade")).toBeHidden();
  });

  test("a screenshot is saved and its path reported", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Screenshot" }).click();
    await expect(page.getByTestId("toast")).toContainText("Screenshot saved to /home/you/Pictures/macOS Emulator/");
  });

  test("a disconnected screen cannot save its last frame, and reconnect enables capture again", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.evaluate(() => window.__fakeCore?.dropScreen());
    const reconnect = page.getByRole("button", { name: "Reconnect" });
    await expect(reconnect).toBeVisible();

    const screenshot = page.getByRole("button", { name: "Screenshot" });
    await screenshot.click();
    await expect(page.getByTestId("toast")).toContainText("There is no screen to capture yet.");
    await expect(page.getByTestId("guest-canvas")).toHaveJSProperty("width", 0);

    await reconnect.click();
    await waitForScreen(page);
    await screenshot.click();
    await expect(page.getByTestId("toast")).toContainText("Screenshot saved to");
  });

  test("switching devices cancels a pending PNG even if the old screen reconnects", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    const canvas = page.getByTestId("guest-canvas");
    // Hold the browser's real PNG until a different display session is live.
    await canvas.evaluate((c: HTMLCanvasElement) => {
      const encode = c.toBlob.bind(c);
      c.toBlob = (callback, type) => {
        encode((blob) => {
          c.addEventListener("finish-test-encode", () => callback(blob), { once: true });
          c.dataset.encoding = "pending";
        }, type);
      };
    });
    await page.getByRole("button", { name: "Screenshot" }).click();
    await expect(canvas).toHaveAttribute("data-encoding", "pending");

    const device = page.getByRole("combobox", { name: "Device", exact: true });
    const original = await device.inputValue();
    await device.selectOption({ index: 1 });
    await expect(page.getByText("Sonoma test is powered off")).toBeVisible();
    await device.selectOption(original);
    await waitForScreen(page);
    await canvas.dispatchEvent("finish-test-encode");
    await expect(page.getByTestId("toast")).toContainText("There is no screen to capture yet.");
  });

  test("the clipboard goes both ways", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    // Host to guest: copy on the host, then click the screen to capture.
    await page.evaluate(() => navigator.clipboard.writeText("from the host"));
    await page.getByTestId("guest-canvas").click();
    await expect.poll(() => inputLog(page)).toContain("cuttext from the host");
    // Guest to host.
    await page.evaluate(() => window.__fakeCore?.guestCopy("from the guest"));
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("from the guest");
    await page.getByRole("button", { name: "Clipboard" }).click();
    await expect(page.getByText("Guest has: from the guest")).toBeVisible();
    await shot(page, "09-clipboard");

    // Switch syncing off: a later guest copy stays in the guest.
    await page.getByLabel("Share the clipboard with the guest").uncheck();
    await page.evaluate(() => window.__fakeCore?.guestCopy("private"));
    await page.waitForTimeout(200);
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("from the guest");
  });

  test("a disconnected display forgets the guest clipboard immediately", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Clipboard" }).click();
    await page.evaluate(() => window.__fakeCore?.guestCopy("old session"));
    const guestText = page.getByText("Guest has: old session");
    await expect(guestText).toBeVisible();
    await page.evaluate(() => window.__fakeCore?.dropScreen());
    await expect(page.getByRole("button", { name: "Reconnect" })).toBeVisible();
    await expect(guestText).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Copy from guest" })).toBeDisabled();
    await expect(page.getByRole("button", { name: "Send to guest" })).toBeDisabled();
  });

  test("a delayed host clipboard read cannot reach the replacement display", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.evaluate(() => {
      Object.defineProperty(navigator.clipboard, "readText", {
        value: () => new Promise<string>((resolve) => {
          document.addEventListener("finish-clipboard-read", () => resolve("private text"), { once: true });
          document.body.dataset.readingClipboard = "yes";
        }),
      });
    });
    await page.getByRole("button", { name: "Clipboard" }).click();
    await page.getByRole("button", { name: "Send to guest" }).click();
    await expect(page.locator("body")).toHaveAttribute("data-reading-clipboard", "yes");
    await page.evaluate(() => window.__fakeCore?.dropScreen());
    await page.getByRole("button", { name: "Reconnect" }).click();
    await waitForScreen(page);
    await page.evaluate(() => document.dispatchEvent(new Event("finish-clipboard-read")));
    await expect(page.getByTestId("toast")).toContainText("Clipboard transfer cancelled");
    expect(await inputLog(page)).not.toContain("cuttext private text");
  });

  test("QEMU does not offer an ineffective folder picker", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Shared folder" }).click();
    await expect(page.getByTestId("shared-folder-note")).toContainText("QEMU");
    await expect(page.getByRole("button", { name: /Choose folder/ })).toHaveCount(0);
  });

  test("Apple folder access requires a stopped guest and defaults to read only for each choice", async ({ page }) => {
    await open(page, "scenario=first-run-vz&os=macos");
    await page.getByRole("button", { name: "Create device and install" }).click();
    await waitForScreen(page);
    const folder = page.getByRole("button", { name: "Shared folder" });
    await folder.click();
    const choose = page.getByRole("button", { name: "Choose folder…" });
    await expect(choose).toBeDisabled();
    await folder.click();
    await page.getByRole("button", { name: "Power off" }).click();
    await expect(page.getByRole("button", { name: "Power on", exact: true }).first()).toBeEnabled();
    await folder.click();
    await choose.click();
    await expect(page.getByTestId("shared-folder-path")).toHaveText("/Users/you/Shared");
    const access = page.getByTestId("shared-folder-access");
    await expect(access).toContainText("Read only");
    await expect(page.getByTestId("shared-folder-note")).toContainText("/Volumes/My Shared Files/Shared");
    const write = page.getByLabel("Allow the guest to edit");
    await write.check();
    await page.getByRole("button", { name: "Choose writable folder…" }).click();
    await expect(access).toContainText("Read and write");
    await expect(write).not.toBeChecked();
    await choose.click();
    await expect(access).toContainText("Read only");
    await shot(page, "10-shared-folder");
    await page.getByRole("button", { name: "Remove" }).click();
    await expect(page.getByTestId("shared-folder-path")).toHaveText("No folder chosen");
    await expect(access).toHaveCount(0);
  });

  test("shows the accelerator and the runtime notes", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    const strip = page.getByTestId("runtime-strip");
    await expect(strip).toContainText("KVM");
    await strip.getByRole("button", { name: /Show 1 note/ }).click();
    await expect(strip.getByRole("list", { name: "Runtime notes" })).toContainText("kvm.ignore_msrs");
  });

  test("warns when there is no hardware acceleration", async ({ page }) => {
    await open(page, "scenario=slow");
    await waitForScreen(page);
    const strip = page.getByTestId("runtime-strip");
    await expect(strip).toContainText("TCG");
    await expect(strip.getByRole("alert")).toContainText("Slow: no hardware acceleration");
    await shot(page, "11-slow-warning");
  });
});
