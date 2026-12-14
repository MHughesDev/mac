import { expect, test } from "@playwright/test";
import { open, shot } from "./helpers";

test.describe("the update notice", () => {
  test("shows a newer release with a link, and opens only its page when asked", async ({ page }) => {
    await open(page, "update=1");
    const notice = page.getByTestId("update-notice");
    await expect(notice).toContainText("macOS Emulator 9.9.9 is available (you have 0.1.0)");
    await shot(page, "30-update-notice");
    await notice.getByRole("button", { name: "See what is new" }).click();
    await expect.poll(() => page.evaluate(() => window.__fakeCore?.openedUrls ?? [])).toEqual(["https://github.com/MHughesDev/mac/releases/tag/v9.9.9"]);
    await notice.getByRole("button", { name: "Dismiss" }).click();
    await expect(notice).toBeHidden();
  });

  test("shows nothing when the app is up to date", async ({ page }) => {
    await open(page);
    await expect(page.getByTestId("update-notice")).toHaveCount(0);
  });

  test("the setting is in Settings", async ({ page }) => {
    await open(page, "update=1");
    await page.getByRole("button", { name: "Settings" }).click();
    await expect(page.getByLabel("Look for a newer release on GitHub when the app starts")).toBeChecked();
  });
});
