import { expect, test } from "@playwright/test";
import { open, shot } from "./helpers";

const manager = async (page: import("@playwright/test").Page, query = "") => {
  await open(page, query);
  await page.getByRole("navigation", { name: "Views" }).getByRole("button", { name: "Devices" }).click();
  await expect(page.getByRole("table", { name: "Devices" })).toBeVisible();
};

test.describe("the device manager", () => {
  test("lists devices with their state, accelerator and resources", async ({ page }) => {
    await manager(page);
    const row = page.getByTestId("device-row-Sequoia dev");
    await expect(row).toContainText("macOS 15 Sequoia");
    await expect(row).toContainText("6 CPU, 16 GiB, 120 GiB");
    await expect(row).toContainText("1280 x 800");
    await expect(row).toContainText("running");
    await expect(row).toContainText("KVM");
    await expect(page.getByTestId("device-row-Sonoma test")).toContainText("stopped");
    await expect(page.getByRole("region", { name: "Runtime notes" })).toContainText("kvm.ignore_msrs");
    await shot(page, "12-device-manager");
  });

  test("a slow device is flagged in the list", async ({ page }) => {
    await manager(page, "scenario=slow");
    await expect(page.getByTestId("device-row-Sequoia dev")).toContainText("slow");
    await expect(page.getByRole("region", { name: "Runtime notes" })).toContainText("Slow: this device runs without hardware acceleration");
  });

  test("creates a device, enforcing the core's limits", async ({ page }) => {
    await manager(page);
    await page.getByRole("button", { name: "Create device" }).click();
    const dialog = page.getByRole("dialog", { name: "Create a device" });
    await dialog.getByRole("button", { name: "Create device" }).click();
    await expect(dialog.getByText("Give the device a name.")).toBeVisible();

    await dialog.getByLabel("Name").fill("Build agent");
    await dialog.getByLabel("CPUs").fill("0");
    await dialog.getByLabel("Memory (GiB)").fill("1");
    await dialog.getByLabel("Disk (GiB)").fill("10");
    await expect(dialog.getByText("Use 1 to 64 CPUs.")).toBeVisible();
    await expect(dialog.getByText(/Use 2 to 512 GiB/)).toBeVisible();
    await expect(dialog.getByText("Use 32 to 4096 GiB.")).toBeVisible();
    await shot(page, "13-create-device-errors");

    await dialog.getByLabel("CPUs").fill("2");
    await dialog.getByLabel("Memory (GiB)").fill("6");
    await dialog.getByLabel("Disk (GiB)").fill("64");
    await dialog.getByLabel("Operating system").selectOption("14");
    await dialog.getByLabel("Resolution", { exact: true }).selectOption("2560x1440");
    await dialog.getByLabel(/Retina/).check();
    await shot(page, "14-create-device");
    await dialog.getByRole("button", { name: "Create device" }).click();
    const row = page.getByTestId("device-row-Build agent");
    await expect(row).toContainText("macOS 14 Sonoma");
    await expect(row).toContainText("2 CPU, 6 GiB, 64 GiB");
    await expect(row).toContainText("2560 x 1440 (Retina)");
  });

  test("the newest macOS offered is the backend's ceiling", async ({ page }) => {
    await manager(page);
    await page.getByRole("button", { name: "Create device" }).click();
    const options = await page.getByRole("dialog").getByLabel("Operating system").locator("option").allTextContents();
    expect(options[0]).toBe("macOS 26 Tahoe");
    expect(options.at(-1)).toBe("Use an existing disk image...");
  });

  test("the version list and the Mac model come from the core", async ({ page }) => {
    await manager(page);
    await page.getByRole("button", { name: "Create device" }).click();
    let dialog = page.getByRole("dialog", { name: "Create a device" });
    expect(await dialog.getByLabel("Operating system").locator("option").allTextContents()).toEqual([
      "macOS 26 Tahoe",
      "macOS 15 Sequoia",
      "macOS 14 Sonoma",
      "macOS 13 Ventura",
      "macOS 12 Monterey",
      "Use an existing disk image...",
    ]);
    const model = dialog.getByLabel("Mac model");
    await expect(model).toHaveValue("iMacPro1,1");
    expect(await model.locator("option").count()).toBe(4);
    await dialog.getByLabel("Name").fill("Pro box");
    await model.selectOption("MacPro7,1");
    await shot(page, "22-create-device-model");
    await dialog.getByRole("button", { name: "Create device" }).click();
    await expect(page.getByTestId("device-row-Pro box")).toBeVisible();
    // The choice stuck: editing the device shows it.
    await page.getByRole("button", { name: "Edit Pro box" }).click();
    dialog = page.getByRole("dialog", { name: "Edit Pro box" });
    await expect(dialog.getByLabel("Mac model")).toHaveValue("MacPro7,1");
  });

  test("a backend with one model and fewer releases offers no model choice", async ({ page }) => {
    await manager(page, "scenario=one-model");
    await page.getByRole("button", { name: "Create device" }).click();
    const dialog = page.getByRole("dialog", { name: "Create a device" });
    await expect(dialog.getByLabel("Mac model")).toHaveCount(0);
    expect((await dialog.getByLabel("Operating system").locator("option").allTextContents()).length).toBe(4);
  });

  test("edits a stopped device but not a running one, and the disk never shrinks", async ({ page }) => {
    await manager(page);
    await expect(page.getByRole("button", { name: "Edit Sequoia dev" })).toBeDisabled();
    await page.getByRole("button", { name: "Edit Sonoma test" }).click();
    const dialog = page.getByRole("dialog", { name: "Edit Sonoma test" });
    await expect(dialog.getByText("The macOS image cannot change")).toBeVisible();
    await dialog.getByLabel("Disk (GiB)").fill("60");
    await expect(dialog.getByText("The disk can grow but not shrink: use 80 to 4096 GiB.")).toBeVisible();
    await dialog.getByLabel("Disk (GiB)").fill("100");
    await dialog.getByLabel("CPUs").fill("8");
    await dialog.getByLabel("Name").fill("Sonoma QA");
    await dialog.getByRole("button", { name: "Save changes" }).click();
    const row = page.getByTestId("device-row-Sonoma QA");
    await expect(row).toContainText("8 CPU, 8 GiB, 100 GiB");
  });

  test("a duplicate shows its progress while the disk copies", async ({ page }) => {
    await manager(page);
    await page.evaluate(() => {
      if (window.__fakeCore) window.__fakeCore.holdDuplicate = true;
    });
    await page.getByRole("button", { name: "Duplicate Tahoe clean", exact: true }).click();
    const bar = page.getByRole("progressbar", { name: "Duplicate progress" });
    await expect(bar).toHaveAttribute("aria-valuenow", "40");
    await expect(page.getByRole("region", { name: "Duplicating" })).toContainText("Copying Tahoe clean to Tahoe clean copy (40%)");
    await shot(page, "16-duplicate-progress");
    await page.evaluate(() => window.__fakeCore?.releaseDuplicate());
    await expect(page.getByTestId("device-row-Tahoe clean copy")).toBeVisible();
    await expect(bar).toBeHidden();
    await expect(page.getByText("The copy has its own copy of the disk and no snapshots.")).toBeVisible();
  });

  test("a running device cannot be duplicated", async ({ page }) => {
    await manager(page);
    await expect(page.getByRole("button", { name: "Duplicate Sequoia dev", exact: true })).toBeDisabled();
  });

  test("duplicates and deletes with a confirmation", async ({ page }) => {
    await manager(page);
    await page.getByRole("button", { name: "Duplicate Tahoe clean", exact: true }).click();
    await expect(page.getByTestId("device-row-Tahoe clean copy")).toBeVisible();
    await page.getByRole("button", { name: "Duplicate Tahoe clean", exact: true }).click();
    await expect(page.getByTestId("device-row-Tahoe clean copy 2")).toBeVisible();

    await page.getByRole("button", { name: "Delete Tahoe clean copy", exact: true }).click();
    const confirm = page.getByRole("dialog", { name: "Delete Tahoe clean copy?" });
    await shot(page, "15-delete-confirm");
    await confirm.getByRole("button", { name: "Cancel" }).click();
    await expect(page.getByTestId("device-row-Tahoe clean copy")).toBeVisible();
    await page.getByRole("button", { name: "Delete Tahoe clean copy", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete" }).click();
    await expect(page.getByTestId("device-row-Tahoe clean copy")).toBeHidden();
    await expect(page.getByRole("button", { name: "Delete Sequoia dev" })).toBeDisabled();
  });

  test("with no devices it says so and offers to create one", async ({ page }) => {
    await open(page, "scenario=first-run");
    await page.getByRole("dialog", { name: "Set up macOS Emulator" }).getByRole("button", { name: "Skip for now" }).click();
    await expect(page.getByText("No devices yet")).toBeVisible();
    await shot(page, "16-no-devices");
  });
});
