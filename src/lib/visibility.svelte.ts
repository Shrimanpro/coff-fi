/** Whether the page is on screen. Per-frame UI work (progress bars, lyrics) stops while it isn't. */
export const page = $state({ visible: typeof document === "undefined" || !document.hidden });

if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", () => (page.visible = !document.hidden));
}
