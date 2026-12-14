// Puts the fake core in place when the page runs outside the Tauri window.
import type { Scenario } from "./fakeCore";

export async function installFakeCoreIfNeeded(): Promise<boolean> {
  if ("__TAURI_INTERNALS__" in window) return false;
  const { installFakeCore } = await import("./fakeCore");
  const q = new URLSearchParams(window.location.search);
  const scenario = (q.get("scenario") ?? "ready") as Scenario;
  installFakeCore({ scenario, hostOs: q.get("os") ?? "linux", update: q.get("update") === "1" });
  return true;
}
