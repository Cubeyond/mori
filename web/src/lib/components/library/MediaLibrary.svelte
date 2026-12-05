<!-- SPDX-FileCopyrightText: 2026 Cubeyond
     SPDX-License-Identifier: AGPL-3.0-or-later -->

<script lang="ts">
  import { pageTitle } from '#lib/features/page-title';
  import Button from '#lib/components/ui/button/button.svelte';
  import { CollectionSearch } from '#lib/features/collection-search';
  import { bootstrap } from '#lib/api/bootstrap';
  import CollectionToolbar from './CollectionToolbar.svelte';
  /** Authenticated gallery orchestration; administration never enters its document flow. */
  import { resolve } from '$app/paths';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { onMount, untrack } from 'svelte';
  import {
    X,
    ArrowUpRight,
    Plus,
    SquareDashedMousePointer,
  } from '@lucide/svelte';
  import {
    api,
    apiData,
    message,
    loadSession,
    session,
    type MediaItem,
    type Album,
  } from '#lib/api/client';
  import MediaSelection from './MediaSelection.svelte';
  import PageEnd from './PageEnd.svelte';
  import { openUploader } from '#lib/features/upload';
  import MediaDialog from '#lib/components/library/MediaDialog.svelte';

  /** Metadata never crosses this mounted administrator library. */
  const search = new CollectionSearch((offset, limit, q, signal) =>
    apiData(
      api.GET('/v1/admin/videos', {
        params: { query: { offset, limit, q } },
        signal,
      }),
    ),
  );
  /** Search applies to the entire authorized collection, not just loaded pages. */
  let query = $state('');
  /** Selection mode leaves individual playback and sharing intact when dismissed. */
  let selecting = $state(false);
  /** Metadata only; the gallery loads no video source before playback intent. */
  let videos = $state<MediaItem[]>([]),
    albums = $state<Album[]>([]);
  /** Exact server count after the current search filter. */
  let total = $state(0);
  /** The last issued query and cancellation token reject obsolete responses. */
  let searched = '',
    request: AbortController | undefined;
  /** Session discovery, pagination, and scoped floating feedback. */
  let loaded = $state(false),
    more = $state(false),
    appendFailed = $state(false),
    error = $state(''),
    notice = $state('');
  /** A single top-layer operation can be active while the gallery remains mounted. */
  let editing = $state<MediaItem | null>(null);
  /** Avoid overlapping polling and user-triggered refresh responses. */
  let refreshing = $state(false);

  /** Refresh the visible metadata window, retaining already loaded pagination depth. */
  async function refresh(append = false, reset = false): Promise<void> {
    if (
      (refreshing && !reset) ||
      (append && (!more || query.trim() !== searched))
    )
      return;
    request?.abort();
    const controller = new AbortController(),
      signal = controller.signal;
    request = controller;
    const q = query.trim();
    searched = q;
    refreshing = true;
    error = '';
    if (append || reset) appendFailed = false;
    try {
      const list = append
        ? await search.append(q, videos, total, signal)
        : await search.read(
            q,
            0,
            reset ? 30 : Math.max(30, videos.length),
            signal,
            !reset,
          );
      if (signal.aborted) return;
      total = list.total;
      videos = list.videos;
      more = list.has_more;
    } catch (failure) {
      if (!signal.aborted) {
        if (append) appendFailed = true;
        error = message(failure);
      }
    } finally {
      if (!signal.aborted) refreshing = false;
    }
  }
  /** Refresh mounted metadata after a background upload or album mutation. */
  function syncLibrary(): void {
    request?.abort();
    refreshing = false;
    search.clear();
    void refresh();
    void loadAlbums();
  }
  /** Album choices change on initial load and mutations, never on each keystroke. */
  async function loadAlbums(): Promise<void> {
    try {
      albums = await apiData(api.GET('/v1/admin/albums'));
    } catch (failure) {
      error = message(failure);
    }
  }
  /** Editors invalidate cached metadata before the authoritative refresh. */
  async function changed(): Promise<void> {
    request?.abort();
    refreshing = false;
    search.clear();
    await Promise.all([refresh(), loadAlbums()]);
  }
  /** The video's own menu is the sole entry point for editing and sharing. */
  function edit(video: MediaItem): void {
    editing = video;
  }
  /** Keep selected metadata current after publication completes inside the menu. */
  function updateSelected(video: MediaItem): void {
    editing = video;
  }
  /** Keep successful action feedback outside the gallery's layout. */
  function notify(value: string): void {
    notice = value;
  }

  $effect(() => {
    if (!$session.authenticated)
      untrack(() => {
        request?.abort();
        search.clear();
        videos = [];
        total = 0;
        more = false;
      });
  });
  $effect(() => {
    const q = query.trim();
    if (!loaded || !$session.authenticated || q === untrack(() => searched))
      return;
    if (untrack(() => search.complete || search.cached(q) !== null)) {
      untrack(() => {
        void refresh(false, true);
      });
      return;
    }
    const timer = setTimeout(() => {
      void refresh(false, true);
    }, 80);
    return () => {
      clearTimeout(timer);
    };
  });
  $effect(() => {
    if (!notice) return;
    const timer = setTimeout(() => (notice = ''), 6000);
    return () => {
      clearTimeout(timer);
    };
  });
  onMount(() => {
    const lifecycle = new AbortController();
    void (async () => {
      try {
        if (bootstrap === null) await loadSession();
        if (!lifecycle.signal.aborted && $session.authenticated) {
          await Promise.all([refresh(), loadAlbums()]);
          if (page.url.searchParams.has('upload')) openUploader();

          if (
            page.url.searchParams.has('upload') ||
            page.url.searchParams.has('manage')
          )
            await goto(resolve('/gallery'), {
              state: page.state,
              shallow: true,
              replace: true,
            });
        }
      } catch (failure) {
        error = message(failure);
      } finally {
        loaded = true;
      }
    })();
    window.addEventListener('mori:library-changed', syncLibrary);
    /** A returning tab refreshes metadata once instead of polling while hidden. */
    const visible = (): void => {
      if (!document.hidden && $session.authenticated) void refresh();
    };
    document.addEventListener('visibilitychange', visible);

    const timer = setInterval(() => {
      if (
        !document.hidden &&
        document.querySelector('dialog[open]') === null &&
        $session.authenticated &&
        editing === null
      )
        void refresh();
    }, 30000);
    return () => {
      lifecycle.abort();
      request?.abort();
      search.clear();
      clearInterval(timer);
      window.removeEventListener('mori:library-changed', syncLibrary);
      document.removeEventListener('visibilitychange', visible);
    };
  });
</script>

<svelte:head><title>{pageTitle('Gallery')}</title></svelte:head>
<main>
  <div class="page-heading">
    <h1>Gallery</h1>
    {#if loaded && $session.authenticated}<div class="flex items-center gap-2">
        <Button
          variant="outline"
          type="button"
          aria-pressed={selecting}
          disabled={videos.length === 0}
          onclick={() => {
            selecting = !selecting;
          }}
          ><SquareDashedMousePointer size={17} />{selecting
            ? 'Done'
            : 'Select'}</Button
        ><Button
          variant="default"
          type="submit"
          class="button primary"
          onclick={() => {
            openUploader();
          }}><Plus size={16} />Upload media</Button
        >
      </div>{/if}
  </div>
  {#if loaded && $session.authenticated}<CollectionToolbar
      bind:query
      count={total}
      label="Search gallery"
    />{/if}
  {#if !loaded}<p class="empty muted" role="status">Opening your library…</p>
  {:else if !$session.authenticated}<div class="empty">
      <h2>Your private library.</h2>
      <Button variant="ghost" class="text-action" href={resolve('/login')}
        >Log in to continue<ArrowUpRight size={17} /></Button
      >
    </div>
  {:else if videos.length > 0}<MediaSelection
      {videos}
      {albums}
      bind:selecting
      onmanage={edit}
      oncomplete={changed}
    />
    {#if more}<PageEnd
        busy={refreshing}
        failed={appendFailed}
        offset={videos.length}
        onnext={() => void refresh(true)}
      />{/if}
  {:else if query.trim()}<div class="empty-state">
      <h2>No matching media</h2>
      <p>Try another name.</p>
    </div>
  {:else}<div class="empty">
      <h2>Your library is empty.</h2>
      <p>Upload an image or video to get started. Albums are optional.</p>
    </div>{/if}
</main>

{#if loaded && $session.authenticated}
  {#if editing !== null}<MediaDialog
      video={editing}
      {albums}
      onclose={() => (editing = null)}
      oncomplete={changed}
      onnotice={notify}
      onupdate={updateSelected}
    />{/if}
{/if}

<div class="feedback">
  {#if notice}<div class="toast">
      <p role="status">{notice}</p>
      <Button
        variant="ghost"
        size="icon"
        type="submit"
        class="icon-button"
        aria-label="Dismiss notification"
        onclick={() => (notice = '')}><X size={16} /></Button
      >
    </div>{/if}
  {#if error}<div class="toast failure">
      <p role="alert">{error}</p>
      <Button
        variant="ghost"
        size="icon"
        type="submit"
        class="icon-button"
        aria-label="Dismiss error"
        onclick={() => (error = '')}><X size={16} /></Button
      >
    </div>{/if}
</div>

<style>
  .empty {
    min-height: 55svh;
    display: flex;
    flex-direction: column;
    justify-content: center;
    align-items: center;
    gap: 12px;
    padding: 32px 20px;
    color: var(--muted-foreground);
    text-align: center;
    font-size: 14px;
  }
  .empty h2 {
    color: var(--foreground);
    font-size: 24px;
  }
  .feedback {
    position: fixed;
    z-index: 10;
    bottom: 22px;
    right: 22px;
    max-width: min(420px, calc(100% - 32px));
    display: grid;
    gap: 10px;
  }
  .toast {
    display: flex;
    align-items: center;
    gap: 14px;
    background: var(--popover);
    border: 1px solid var(--input);
    box-shadow: 0 6px 30px #0004;
    border-radius: 6px;
    padding: 2px 5px 2px 16px;
    color: var(--foreground);
    font-size: 13px;
  }
  .toast p {
    flex: 1;
    line-height: 1.6;
  }
  .toast.failure {
    color: var(--destructive);
  }
  @media (max-width: 480px) {
    .feedback {
      right: 16px;
      bottom: 16px;
    }
  }
</style>
