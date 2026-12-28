import { expect, test } from "@playwright/test";
import { open, shot, waitForScreen } from "./helpers";

const OSK = "k".repeat(64);

test.describe("first-time setup", () => {
  test("walks through the OSK key, the accelerator and the install, with progress", async ({ page }) => {
    await open(page, "scenario=first-run&os=windows");
    await page.evaluate(() => {
      if (window.__fakeCore) window.__fakeCore.autoInstall = false;
    });
    const wizard = page.getByRole("dialog", { name: "Set up macOS Emulator" });
    await expect(wizard).toBeVisible();
    await expect(page.getByTestId("setup-chip")).toContainText("required");
    await shot(page, "17-wizard-welcome");
    await wizard.getByRole("button", { name: "Get started" }).click();

    // The OSK key: checked for length, never shown.
    const key = wizard.getByLabel("OSK key");
    await expect(key).toHaveAttribute("type", "password");
    await expect(wizard.getByRole("button", { name: "Save key" })).toBeDisabled();
    await key.fill("short");
    await expect(wizard.getByText("The OSK key is 64 characters; this has 5.")).toBeVisible();
    await key.fill(OSK);
    await shot(page, "18-wizard-osk");
    await wizard.getByRole("button", { name: "Save key" }).click();

    // The acceleration choice: WHPX is flagged as this computer's.
    await expect(wizard.getByText("How should macOS be accelerated?")).toBeVisible();
    await expect(wizard.getByText("this computer", { exact: true })).toBeVisible();
    await expect(wizard.getByRole("radio", { name: /Auto/ })).toBeChecked();
    await wizard.getByRole("radio", { name: /WHPX/ }).check();
    await shot(page, "19-wizard-acceleration");
    await wizard.getByRole("button", { name: "Continue" }).click();

    // The install, shown with its progress.
    await wizard.getByLabel("macOS version").selectOption("15");
    await wizard.getByRole("button", { name: "Create device and install" }).click();
    await expect(wizard.getByTestId("install-state")).toHaveAttribute("data-phase", "downloading");
    await page.evaluate(() => window.__fakeCore?.setInstall("downloading", 42, "Downloading macOS recovery from Apple"));
    await expect(wizard.getByRole("progressbar", { name: "Install progress" })).toHaveAttribute("aria-valuenow", "42");
    await expect(page.getByTestId("setup-chip")).toContainText("in progress");
    await shot(page, "20-wizard-installing");
    // The guest needs input. The wizard must get out of the way before setup can finish.
    await page.evaluate(() => window.__fakeCore?.setInstall("idle", null));
    await expect(wizard).toBeHidden();
    await waitForScreen(page);
    await page.getByTestId("guest-canvas").click();
    await expect(page.getByTestId("capture-hint")).toContainText("Keyboard captured");
    await expect(page.getByTestId("setup-chip")).toContainText("in progress");
    await page.getByRole("button", { name: "Finish setup" }).click();
    await page.getByRole("button", { name: "Cancel" }).click();
    await expect(page.getByTestId("setup-chip")).toContainText("in progress");
    await page.getByRole("button", { name: "Finish setup" }).click();
    await page.getByRole("button", { name: "Stop and save" }).click();
    await expect(page.getByTestId("setup-chip")).toContainText("done");
    await expect(page.getByText("macOS 15 is powered off")).toBeVisible();
    await expect(page.getByRole("button", { name: "Finish setup" })).toHaveCount(0);
    await shot(page, "21-wizard-done");

    // The choices stuck, and the new device exists.
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Settings" }).click();
    await expect(page.getByLabel("Accelerator")).toHaveValue("whpx");
    await expect(page.getByTestId("osk-state")).toContainText("stored");
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Devices" }).click();
    await expect(page.getByTestId("device-row-macOS 15")).toBeVisible();
  });

  test("skipping leaves setup required and does not nag again", async ({ page }) => {
    await open(page, "scenario=first-run");
    await page.getByRole("dialog", { name: "Set up macOS Emulator" }).getByRole("button", { name: "Skip for now" }).click();
    await expect(page.getByRole("dialog")).toBeHidden();
    await expect(page.getByTestId("setup-chip")).toContainText("required");
    await page.waitForTimeout(3000); // past a refresh
    await expect(page.getByRole("dialog")).toBeHidden();
    await page.getByTestId("setup-chip").click();
    await expect(page.getByRole("dialog", { name: "Set up macOS Emulator" })).toBeVisible();
  });

  test("a failed install says why and can be retried", async ({ page }) => {
    await open(page, "scenario=first-run");
    await page.evaluate(() => {
      if (window.__fakeCore) window.__fakeCore.autoInstall = false;
    });
    await page.getByRole("button", { name: "Get started" }).click();
    await page.getByLabel("OSK key").fill(OSK);
    await page.getByRole("button", { name: "Save key" }).click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.getByRole("button", { name: "Create device and install" }).click();
    await page.evaluate(() => window.__fakeCore?.setInstall("failed", null, "The download from Apple failed."));
    await expect(page.getByTestId("install-state")).toContainText("The download from Apple failed.");
    await expect(page.getByRole("button", { name: "Try again" })).toBeEnabled();
    await page.evaluate(() => {
      if (window.__fakeCore) window.__fakeCore.autoInstall = true;
    });
    await page.getByRole("button", { name: "Try again" }).click();
    await waitForScreen(page);
    expect(await page.evaluate(() => window.__fakeCore?.devices().length)).toBe(1);
  });

  test("Apple silicon offers a restore image and hands off to Setup Assistant", async ({ page }) => {
    await open(page, "scenario=first-run-vz&os=macos");
    const wizard = page.getByRole("dialog", { name: "Set up macOS Emulator" });
    await expect(wizard.getByLabel("macOS version")).toHaveValue("latest");
    await expect(wizard.getByText("OSK key")).toHaveCount(0);
    await expect(wizard.getByRole("radio")).toHaveCount(0);
    await wizard.getByLabel("macOS version").selectOption("15.2");
    await wizard.getByRole("button", { name: "Create device and install" }).click();
    await expect(wizard).toBeHidden();
    await waitForScreen(page);
    await expect(page.getByRole("region", { name: "Finish macOS setup" })).toContainText("Setup Assistant");
    expect(await page.evaluate(() => window.__fakeCore?.devices()[0])).toMatchObject({
      backend: "vz", state: "running", setup: "in_progress", spec: { image: { kind: "recovery", version: "15.2" } },
    });
    await page.getByRole("button", { name: "Settings" }).click();
    await expect(page.getByLabel("Accelerator")).toHaveCount(0);
    await expect(page.getByTestId("osk-state")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Forget the OSK key" })).toHaveCount(0);
    await page.getByRole("button", { name: "Devices" }).click();
    await page.getByRole("button", { name: "Create device" }).click();
    await expect(page.getByLabel("Operating system")).toHaveValue("latest");
    await expect(page.getByRole("option", { name: "Use an existing disk image..." })).toHaveCount(0);
  });

  test("setup that is already done does not open the wizard", async ({ page }) => {
    await open(page);
    await expect(page.getByRole("dialog")).toBeHidden();
    await expect(page.getByTestId("setup-chip")).toContainText("done");
  });
});

test.describe("settings", () => {
  test("remaps the keyboard, swapping Command and Option rather than clashing", async ({ page }) => {
    await open(page);
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Settings" }).click();
    const map = page.getByRole("list", { name: "Key mapping" });
    await expect(map).toContainText("Super acts as Command");
    await expect(map).toContainText("Alt acts as Option");
    await expect(map).toContainText("Ctrl acts as Control");

    await page.getByLabel("Command is").selectOption("ctrl");
    await expect(map).toContainText("Ctrl acts as Command");
    await expect(map).toContainText("Super acts as Control");

    // Making Option the key that is already Command swaps them.
    await page.getByLabel("Option is").selectOption("ctrl");
    await expect(page.getByLabel("Command is")).toHaveValue("alt");
    await expect(map).toContainText("Alt acts as Command");
    await expect(map).toContainText("Ctrl acts as Option");
    await shot(page, "22-settings");

    // The new mapping reaches the guest: Ctrl is Option now.
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Screen" }).click();
    await expect(page.getByTestId("display-area")).toHaveAttribute("data-status", "live");
    await page.getByTestId("guest-canvas").click();
    await page.keyboard.down("Control");
    await expect.poll(() => page.evaluate(() => window.__fakeCore?.inputLog ?? [])).toContain("key 65513 down");
  });

  test("changes the release chord and the label that shows it", async ({ page }) => {
    await open(page);
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Settings" }).click();
    await page.getByLabel("Release the keyboard with").selectOption("ctrl+shift+alt");
    await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Screen" }).click();
    await expect(page.getByTestId("display-area")).toHaveAttribute("data-status", "live");
    await page.getByTestId("guest-canvas").click();
    await expect(page.getByTestId("capture-hint")).toContainText("Press Ctrl+Shift+Alt to release.");
    await page.keyboard.down("Control");
    await page.keyboard.down("Alt");
    await expect(page.getByTestId("capture-hint")).toContainText("Keyboard captured");
    await page.keyboard.down("Shift");
    await expect(page.getByTestId("capture-hint")).toContainText("Click the screen");
  });
});
