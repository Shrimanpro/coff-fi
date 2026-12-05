<script lang="ts">
  // Shown while something outside coff-fi plays on the Spotify account: Discord "Listen Along"
  // (or another app) on this same account, or Spotify Connect on another device. Coff-fi's own
  // song is paused meanwhile; the button goes back to it.
  import { api } from "../lib/ipc";
  import { sp, toast } from "../lib/state.svelte";
  import Icon from "./Icon.svelte";

  let { tone = "default" }: { tone?: "default" | "light" } = $props();
  const a = $derived(sp.away);
  const text = $derived(a ? (a.by === "external" ? "Listening along on Spotify" : `Playing on ${a.by}`) : "");

  function back(e: MouseEvent) {
    e.stopPropagation();
    api.spotifyBack().catch((x) => toast(String(x)));
  }
</script>

{#if a}
  <div class="away" class:light={tone === "light"} title={text}>
    <span class="dot" class:live={a.playing}></span>
    <span class="ellipsis">{text}</span>
    <button onclick={back} title="Stop listening along and resume your coff-fi queue">Back to coff-fi</button>
  </div>
{/if}

<style>
  .away {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    max-width: 100%;
    min-width: 0;
    padding: 3px 4px 3px 10px;
    border-radius: 999px;
    font-size: 11.5px;
    font-weight: 650;
    color: #1db954;
    background: color-mix(in srgb, #1db954 15%, transparent);
  }
  .light {
    color: #fff;
    background: rgba(255, 255, 255, 0.16);
  }
  .dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: currentColor;
    opacity: 0.6;
  }
  .dot.live {
    opacity: 1;
    animation: pulse 1.6s ease-in-out infinite;
  }
  @keyframes pulse {
    50% {
      opacity: 0.35;
    }
  }
  button {
    flex: none;
    padding: 2px 8px;
    border-radius: 999px;
    font: inherit;
    font-weight: 700;
    color: inherit;
    background: color-mix(in srgb, currentColor 18%, transparent);
    -webkit-tap-highlight-color: transparent;
  }
  button:hover {
    background: color-mix(in srgb, currentColor 28%, transparent);
  }
  @media (prefers-reduced-motion: reduce) {
    .dot.live {
      animation: none;
    }
  }
</style>
