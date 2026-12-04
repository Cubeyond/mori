<!-- SPDX-FileCopyrightText: 2026 Cubeyond
     SPDX-License-Identifier: AGPL-3.0-or-later -->

<script lang="ts">
  import Button from '#lib/components/ui/button/button.svelte';

  let {
    busy,
    failed,
    offset,
    onnext,
  }: {
    busy: boolean;
    failed: boolean;
    offset: number;
    onnext: () => void;
  } = $props();

  let sentinel = $state<HTMLDivElement>();
  const supported = typeof IntersectionObserver !== 'undefined';

  $effect(() => {
    if (!supported || sentinel === undefined || busy || failed || offset === 0)
      return;
    const observer = new IntersectionObserver(
      ([entry]) => {
        if (entry?.isIntersecting !== true) return;
        onnext();
      },
      { rootMargin: '0px 0px 240px 0px' },
    );
    observer.observe(sentinel);
    return () => {
      observer.disconnect();
    };
  });
</script>

<div bind:this={sentinel} class="min-h-px py-3 text-center text-sm">
  {#if busy}
    <p class="muted" role="status">Loading more media…</p>
  {:else if failed || !supported}
    <Button variant="outline" type="button" onclick={onnext}>
      {failed ? 'Retry loading more' : 'Load more'}
    </Button>
  {/if}
</div>
