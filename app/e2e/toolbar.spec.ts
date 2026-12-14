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

  test("the shared folder picker is a labelled placeholder", async ({ page }) => {
    await open(page);
    await waitForScreen(page);
    await page.getByRole("button", { name: "Shared folder" }).click();
    await expect(page.getByTestId("shared-folder-path")).toHaveText("No folder chosen");
    await expect(page.getByTestId("shared-folder-note")).toContainText("Placeholder");
    await page.getByRole("button", { name: "Choose folder..." }).click();
    await expect(page.getByTestId("shared-folder-path")).toHaveText("/home/you/Shared");
    await expect(page.getByTestId("toast")).toContainText("not shared yet");
    await shot(page, "10-shared-folder");
    await page.getByRole("button", { name: "Remove" }).click();
    await expect(page.getByTestId("shared-folder-path")).toHaveText("No folder chosen");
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
