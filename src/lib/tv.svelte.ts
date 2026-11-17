// "Show on TV": the full-screen Now Playing on a second display (an Apple TV over AirPlay, or any
// external screen). The window itself is managed in Rust (src-tauri/src/tv.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type TvState = {
  /** "Show on TV" is on. */
  on: boolean;
  /** Name of the second display, if one is connected. */
  display: string | null;
  /** The TV view is open on it. */
  showing: boolean;
};

export const tv = $state<TvState>({ on: false, display: null, showing: false });

let watching = false;
export function watchTv() {
  if (watching) return;
  watching = true;
  invoke<TvState>("tv_state")
    .then((s) => Object.assign(tv, s))
    .catch(() => {});
  listen<TvState>("tv://state", (e) => Object.assign(tv, e.payload));
}

export async function setTv(on: boolean) {
  Object.assign(tv, await invoke<TvState>("tv_set", { on }));
}

export const openDisplaySettings = () => invoke<void>("tv_open_display_settings");
