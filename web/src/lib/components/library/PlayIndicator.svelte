<!-- SPDX-FileCopyrightText: 2026 Cubeyond
     SPDX-License-Identifier: AGPL-3.0-or-later -->

<script lang="ts">
  import { Play } from '@lucide/svelte';
</script>

<span aria-hidden="true"
  ><Play size={27} fill="currentColor" strokeWidth={1.5} /></span
>

<style>
  span {
    display: grid;
    place-items: center;
    width: 56px;
    height: 56px;
    color: #fff;
    background: #0b0b14ae;
    border-radius: 50%;
    pointer-events: none;
  }
</style>
