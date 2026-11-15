// Offline downloads (iOS, Navidrome): songs and collections kept on the device so they play
// without a connection. Managed in Rust (src-tauri/src/offline.rs); this mirrors its status.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Tile, Track } from "./types";

export interface OfflinePin {
  kind: string;
  id: string;
  name: string;
}

export interface OfflineStatus {
  enabled: boolean;
  /** Navidrome can't be reached; only downloaded songs play. */
  offline: boolean;
  pins: OfflinePin[];
  total: number;
  done: number;
  failed: number;
  downloading: string[];
  bytes: number;
  track_ids: number[];
}

export const off = $state({
  s: { enabled: false, offline: false, pins: [], total: 0, done: 0, failed: 0, downloading: [], bytes: 0, track_ids: [] } as OfflineStatus,
  /** Downloaded library track ids, for quick lookups. */
  have: new Set<number>(),
  /** Pins as "kind:id" (songs: "song:<Navidrome song id>"). */
  pinned: new Set<string>(),
});

function apply(s: OfflineStatus) {
  off.s = s;
  off.have = new Set(s.track_ids);
  off.pinned = new Set(s.pins.map((p) => `${p.kind}:${p.id}`));
}

let watching = false;
export function watchOffline() {
  if (watching) return;
  watching = true;
  invoke<OfflineStatus>("offline_status").then(apply).catch(() => {});
  listen<OfflineStatus>("offline://changed", (e) => apply(e.payload));
}

const isNavidrome = (t: { path: string }) => t.path.startsWith("navidrome://");
/** Navidrome song id from a track path (`navidrome://<id>.<ext>`). */
const songId = (t: { path: string }) => {
  const rest = t.path.slice("navidrome://".length);
  const dot = rest.lastIndexOf(".");
  return dot > 0 ? rest.slice(0, dot) : rest;
};

export const downloaded = (t: Track) => off.have.has(t.id);
/** Offline and this song isn't on the device: it can't play. */
export const unavailable = (t: Track) => off.s.offline && isNavidrome(t) && !off.have.has(t.id);

export const canDownloadTrack = (t: Track) => off.s.enabled && isNavidrome(t);
export const trackPinned = (t: Track) => off.pinned.has(`song:${songId(t)}`);

/** Collections that can be downloaded: everything but smart playlists. */
export const canDownloadTile = (kind: string, id: string) => off.s.enabled && (kind !== "playlist" || id.startsWith("nd:"));
export const tilePinned = (kind: string, id: string) => off.pinned.has(`${kind}:${id}`);

async function pin(kind: string, id: string, name: string, on: boolean) {
  apply(await invoke<OfflineStatus>("offline_pin", { kind, id, name, on }));
}

export const setTrackDownload = (t: Track, on: boolean) => pin("song", String(t.id), t.title, on);
export const setTileDownload = (t: Pick<Tile, "kind" | "id" | "name">, on: boolean) => pin(t.kind, t.id, t.name, on);

export async function clearDownloads() {
  apply(await invoke<OfflineStatus>("offline_clear"));
}

export const downloadedTracks = () => invoke<Track[]>("offline_tracks");

export function formatBytes(n: number): string {
  if (n < 1e6) return `${Math.round(n / 1e3)} KB`;
  if (n < 1e9) return `${(n / 1e6).toFixed(n < 1e8 ? 1 : 0)} MB`;
  return `${(n / 1e9).toFixed(1)} GB`;
}
