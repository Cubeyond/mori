<!-- SPDX-FileCopyrightText: 2026 Cubeyond
     SPDX-License-Identifier: AGPL-3.0-or-later -->

<script lang="ts">
  import Button from '#lib/components/ui/button/button.svelte';
  /** Accessible, lazy-loaded player with hover, focus, and touch controls. */

  import { onMount } from 'svelte';
  import {
    Play,
    Pause,
    Maximize,
    Volume2,
    VolumeX,
    Ellipsis,
    Download,
    Image,
  } from '@lucide/svelte';
  import type { MediaItem } from '#lib/api/client';
  import { buttonVariants } from '#lib/components/ui/button/variants';
  import { shareValue } from '#lib/features/sharing';
  import CopyButton from './CopyButton.svelte';
  import PlayIndicator from './library/PlayIndicator.svelte';
  /** Video metadata and optional administrator inspector callback. */
  let {
    video,
    onmanage,
    transform = '',
    onfullscreen,
    startPlaying = false,
    onstill,
  }: {
    video: MediaItem;
    onmanage?: ((video: MediaItem) => void) | undefined;
    transform?: string;
    onfullscreen?: (() => Promise<void>) | undefined;
    startPlaying?: boolean;
    onstill?: (() => void) | undefined;
  } = $props();
  /** Bound native video element; sources are attached only after explicit playback intent. */
  let media: HTMLVideoElement;
  /** Player surface used for fullscreen and focus containment. */
  let frame: HTMLDivElement;
  /** Whether an explicit playback action has authorized loading media bytes. */
  let activated = $state(false);
  /** Whether touch interaction has revealed the player controls. */
  let opened = $state(false);
  /** Playback state synchronized with the native video element. */
  let paused = $state(true);
  /** Current playhead position in seconds. */
  let time = $state(0);
  /** Duration reported by the browser after media loading. */
  let duration = $state(0);
  /** Audio mute state synchronized with the video element. */
  let muted = $state(false);
  /** Accessible feedback for sharing or administrator actions. */
  let notice = $state('');
  /** Playback failure presented without exposing private storage details. */
  let failure = $state('');
  /** Keep slow initial buffers distinguishable from a paused frame. */
  let buffering = $state(false);
  const ready = $derived(
    ['ready', 'published', 'publishing', 'revoking'].includes(video.state),
  );
  /** Sharing controls are available only for fully published public videos. */
  const shareable = $derived(
    video.visibility === 'public' && video.state === 'published',
  );
  /** Format a finite media timestamp as a compact minute-and-second label. */
  const clock = (n: number) =>
    `${String(Math.floor((Number.isFinite(n) ? n : 0) / 60)).padStart(2, '0')}:${String(Math.floor((Number.isFinite(n) ? n : 0) % 60)).padStart(2, '0')}`;
  /** Start or pause explicit playback and coordinate the single-active-video policy. */
  async function toggle() {
    failure = '';
    activated = true;
    opened = true;
    await new Promise<void>((resolve) =>
      requestAnimationFrame(() => {
        resolve();
      }),
    );
    if (!media.isConnected) return;
    try {
      if (media.paused) {
        buffering = media.readyState < HTMLMediaElement.HAVE_FUTURE_DATA;
        window.dispatchEvent(
          new CustomEvent('mori:play', { detail: video.id }),
        );
        await media.play();
      } else media.pause();
    } catch (error) {
      buffering = false;
      if (
        error instanceof DOMException &&
        (error.name === 'AbortError' || error.name === 'NotAllowedError')
      )
        return;
      failure =
        'This video could not be played. Check your connection and browser codec support.';
    }
  }
  onMount(() => {
    window.addEventListener('mori:play', coordinate);
    if (startPlaying) void toggle();
    return () => {
      window.removeEventListener('mori:play', coordinate);
      media.pause();
      media.removeAttribute('src');
      media.load();
    };
  });
  /** Pause this player when another video begins explicit playback. */
  function coordinate(event: Event) {
    if ((event as CustomEvent<string>).detail !== video.id) media.pause();
  }
  /** Request standards-based fullscreen with a native Safari fallback. */
  async function fullscreen() {
    if (onfullscreen !== undefined) {
      await onfullscreen();
      return;
    }
    try {
      const supported: Partial<Pick<HTMLDivElement, 'requestFullscreen'>> =
        frame;
      const enter = supported.requestFullscreen;
      if (enter !== undefined) await enter.call(frame);
      else {
        const native = media as HTMLVideoElement & {
          webkitEnterFullscreen?: () => void;
        };
        native.webkitEnterFullscreen?.();
      }
    } catch {
      notice = 'Fullscreen is unavailable in this browser.';
    }
  }
  /** Reveal controls on touch before starting playback, while preserving keyboard activation. */
  function surface(event: MouseEvent) {
    if (
      paused ||
      event.detail === 0 ||
      !('pointerType' in event) ||
      event.pointerType !== 'touch'
    ) {
      void toggle();
      return;
    }
    if (!opened) {
      opened = true;
    } else {
      void toggle();
    }
  }
  /** Open metadata administration without rendering a display name over the picture. */
  function manage(): void {
    onmanage?.(video);
  }
</script>

<div
  bind:this={frame}
  class:opened
  class:playing={activated && !paused}
  class="player"
  role="group"
  aria-label={video.name}
  onfocusout={(e) => {
    if (!frame.contains(e.relatedTarget as Node)) opened = false;
  }}
  style:aspect-ratio={`${String(video.width > 0 ? video.width : 16)} / ${String(video.height > 0 ? video.height : 9)}`}
>
  <video
    bind:this={media}
    style:transform
    src={activated ? (video.playback_url ?? video.media_url) : undefined}
    poster={['ready', 'published', 'publishing', 'revoking'].includes(
      video.state,
    )
      ? (video.poster_url ?? undefined)
      : undefined}
    preload="none"
    playsinline
    bind:paused
    bind:currentTime={time}
    bind:duration
    bind:muted
    onwaiting={() => (buffering = !media.paused)}
    onplaying={() => (buffering = false)}
    onpause={() => (buffering = false)}
    onerror={() => {
      buffering = false;
      failure =
        'Could not load this video. Please retry or check browser support.';
    }}
    aria-label={video.name}><track kind="captions" /></video
  >
  {#if !['ready', 'published', 'publishing', 'revoking'].includes(video.state)}<div
      class="pending"
      role="status"
    >
      {video.state === 'failed'
        ? 'Upload could not be verified'
        : video.state === 'uploading'
          ? 'Upload unfinished'
          : video.state === 'deleting'
            ? 'Withdrawing video…'
            : 'Verifying video…'}
    </div>{/if}
  <button
    type="button"
    class="surface"
    disabled={!ready}
    aria-label={paused
      ? onstill === undefined
        ? 'Play video'
        : 'Play Live Photo'
      : 'Pause playback'}
    onclick={surface}
  >
    {#if ready && paused && !buffering}<PlayIndicator />{/if}
  </button>
  {#if buffering}<span class="buffering" role="status">Loading video…</span
    >{/if}
  <div class="top controls">
    {#if shareable}<CopyButton
        value={shareValue(video, 'media')}
        label="Copy video link"
        icon="link"
      /><CopyButton
        value={shareValue(video, 'iframe')}
        label="Copy iframe"
        icon="code"
      />{/if}
    {#if onmanage}<Button
        variant="ghost"
        size="icon"
        type="submit"
        class="icon-button"
        aria-label="Video options"
        disabled={!['ready', 'published', 'failed'].includes(video.state)}
        onclick={manage}><Ellipsis size={22} strokeWidth={1.5} /></Button
      >{/if}
  </div>
  <div class="bottom controls">
    {#if onstill !== undefined}
      <Button
        variant="ghost"
        size="icon"
        type="button"
        class="icon-button shrink-0"
        aria-label="Show still photo"
        onclick={onstill}
      >
        <Image size={19} strokeWidth={1.5} />
      </Button>
    {/if}
    <Button
      variant="ghost"
      size="icon"
      type="submit"
      class="icon-button shrink-0"
      aria-label={paused ? 'Play video' : 'Pause video'}
      onclick={toggle}
      >{#if paused}<Play
          size={21}
          fill="currentColor"
          strokeWidth={1}
        />{:else}<Pause
          size={21}
          fill="currentColor"
          strokeWidth={1}
        />{/if}</Button
    >
    <span class="timestamp"
      ><span>{clock(time)}</span><span class="time-divider" aria-hidden="true"
        >/</span
      ><span class="duration"
        >{clock(duration > 0 ? duration : video.duration)}</span
      ></span
    ><input
      style:--progress={`${String(duration > 0 ? Math.min(100, Math.max(0, (time / duration) * 100)) : 0)}%`}
      aria-label="Seek video"
      class="min-w-0 flex-1 accent-[#f5f5f5]"
      disabled={!activated}
      type="range"
      min="0"
      max={Number.isFinite(duration) ? duration : 0}
      step="0.1"
      value={time}
      oninput={(e) => {
        if (activated) media.currentTime = Number(e.currentTarget.value);
      }}
    /><Button
      variant="ghost"
      size="icon"
      type="submit"
      class="icon-button shrink-0"
      aria-label={muted ? 'Unmute video' : 'Mute video'}
      onclick={() => (muted = !muted)}
      >{#if muted}<VolumeX size={20} strokeWidth={1.5} />{:else}<Volume2
          size={20}
          strokeWidth={1.5}
        />{/if}</Button
    ><Button
      variant="ghost"
      size="icon"
      type="submit"
      class="icon-button shrink-0"
      aria-label="Enter fullscreen"
      onclick={fullscreen}><Maximize size={20} strokeWidth={1.5} /></Button
    >
  </div>
  {#if failure}<div class="failure" role="alert">
      <p>{failure}</p>
      <p class="mt-2 text-xs muted">
        Download the original if this browser cannot play its format.
      </p>
      <a
        class={buttonVariants({ variant: 'outline', class: 'mt-3' })}
        href={video.media_url}
        rel="external"
        data-sveltekit-reload
        download={video.name + '.' + video.extension}
        ><Download size={16} />Download original</a
      >
      <Button
        variant="outline"
        type="submit"
        class="button mt-3"
        onclick={toggle}>Retry playback</Button
      >
    </div>{/if}
  <span class="sr-only" role="status">{notice}</span>
  {#if notice}<button
      class="notice"
      onclick={() => (notice = '')}
      aria-label="Dismiss playback notification">{notice}</button
    >{/if}
</div>

<style>
  .player {
    position: relative;
    width: 100%;
    overflow: visible;
    /** Media and playback controls stay neutral under every surrounding theme. */
    --foreground: #f5f5f5;
    --muted-foreground: #bcbcbc;
    --card: #1b1b1b;
    --muted: #292929;
    --hover-surface: #292929;
    --border: #444;
    --input: #444;
    --ring: #dedede;
    background: #0e0e0e;
    isolation: isolate;
    container-type: inline-size;
  }
  .pending {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    color: #bcbcbc;
    font-size: 14px;
  }
  .surface {
    position: absolute;
    inset: 0;
    border: 0;
    background: transparent;
    width: 100%;
    height: 100%;
    display: grid;
    place-items: center;
  }
  .buffering {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    color: #f5f5f5;
    text-shadow: 0 1px 3px #000;
    pointer-events: none;
  }
  video {
    pointer-events: none;
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .controls {
    z-index: 1;
    position: absolute;
    left: 0;
    right: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    color: #f5f5f5;
    opacity: 0;
    pointer-events: none;
    transition: opacity 0.18s ease;
  }
  .top {
    top: 0;
    justify-content: flex-end;
    gap: 0;
    padding: 2px 6px 24px 18px;
    background: linear-gradient(#0008, transparent);
  }
  .bottom input[type='range'] {
    margin-left: 11px;
    margin-right: 7px;
    min-height: 44px;
    cursor: pointer;
    appearance: none;
    background: transparent;
  }
  .bottom input[type='range']::-webkit-slider-runnable-track {
    height: 2px;
    background: linear-gradient(
      to right,
      #f5f5f5 var(--progress),
      #ddd7 var(--progress)
    );
  }
  .bottom input[type='range']::-webkit-slider-thumb {
    appearance: none;
    width: 8px;
    height: 8px;
    margin-top: -3px;
    border-radius: 50%;
    background: #f5f5f5;
  }
  .bottom input[type='range']::-moz-range-track {
    height: 2px;
    background: #ddd7;
  }
  .bottom input[type='range']::-moz-range-progress {
    height: 2px;
    background: #f5f5f5;
  }
  .bottom input[type='range']::-moz-range-thumb {
    width: 8px;
    height: 8px;
    border: 0;
    border-radius: 50%;
    background: #f5f5f5;
  }
  .bottom {
    bottom: 0;
    padding: 16px 6px 4px 12px;
    gap: 6px;
    background: linear-gradient(transparent, #000b);
  }
  .timestamp {
    display: inline-flex;
    justify-content: space-between;
    gap: 8px;
    min-width: 90px;
    margin-left: 2px;
    font-size: 13px;
    font-variant-numeric: tabular-nums;
    letter-spacing: 0.035em;
    white-space: nowrap;
    flex-shrink: 0;
  }
  .time-divider {
    opacity: 0.65;
  }
  @container (max-width: 400px) {
    .bottom {
      padding-inline: 6px;
      gap: 4px;
    }
    .timestamp {
      min-width: 80px;
      font-size: 12px;
      margin-left: 0;
      gap: 5px;
    }
    .bottom input[type='range'] {
      margin-inline: 0;
    }
  }
  @container (max-width: 280px) {
    .timestamp {
      min-width: 32px;
    }
    .duration,
    .time-divider {
      display: none;
    }
  }
  .player:hover .controls,
  .player:focus-within .controls,
  .opened .controls {
    opacity: 1;
    pointer-events: auto;
  }
  .failure {
    z-index: 3;
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 20px;
    background: #0e0e0eef;
    font-size: 15px;
    text-align: center;
  }
  .notice {
    z-index: 2;
    position: absolute;
    left: 12px;
    right: 12px;
    bottom: 65px;
    padding: 10px;
    background: #1b1b1b;
    border: 1px solid #ffffff30;
    font-size: 13px;
  }
  .player:fullscreen {
    width: 100vw;
    height: 100vh;
    aspect-ratio: auto !important;
    background: #000;
  }
  @media (hover: none) {
    .player:hover:not(.opened):not(:focus-within) .controls {
      opacity: 0;
      pointer-events: none;
    }
  }
</style>
