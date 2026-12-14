import { expect, type Page } from "@playwright/test";

/** Where the screenshots of a run go (CI uploads this folder as an artifact). */
export const SHOTS = "e2e-screenshots";

export async function shot(page: Page, name: string): Promise<void> {
  await page.screenshot({ path: `${SHOTS}/${name}.png` });
}

export async function open(page: Page, query = ""): Promise<void> {
  await page.goto(`/?${query}`);
  await expect(page.getByRole("navigation", { name: "Views" })).toBeVisible();
}

/** Waits until the guest's screen is up and has drawn something. */
export async function waitForScreen(page: Page): Promise<void> {
  await expect(page.getByTestId("display-area")).toHaveAttribute("data-status", "live");
  // The runtime strip pushes the screen down when it appears; wait for it so the layout holds still.
  await expect(page.getByTestId("runtime-strip")).toBeVisible();
  await expect
    .poll(() =>
      page.getByTestId("guest-canvas").evaluate((c: HTMLCanvasElement) => {
        const d = c.getContext("2d")?.getImageData(10, 100, 1, 1).data;
        return d ? d[0] + d[1] + d[2] : 0;
      }),
    )
    .toBeGreaterThan(0);
}

export const inputLog = (page: Page) => page.evaluate(() => window.__fakeCore?.inputLog ?? []);

export async function canvasBox(page: Page) {
  const box = await page.getByTestId("guest-canvas").boundingBox();
  if (!box) throw new Error("no canvas");
  return box;
}
