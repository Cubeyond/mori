<!-- SPDX-FileCopyrightText: 2026 Cubeyond
     SPDX-License-Identifier: AGPL-3.0-or-later -->

<script lang="ts">
  import { api, apiData, message, session } from '#lib/api/client';
  import AccessGate from '#lib/components/AccessGate.svelte';
  import Button from '#lib/components/ui/button/button.svelte';
  import Input from '#lib/components/ui/input/input.svelte';
  import { pageTitle } from '#lib/features/page-title';

  let currentPassword = $state('');
  let newPassword = $state('');
  let confirmation = $state('');
  let saving = $state(false);
  let changed = $state(false);
  let error = $state('');

  /** Change the password and use the new session for subsequent requests. */
  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (saving) return;
    error = '';
    changed = false;
    if (newPassword !== confirmation) {
      error = 'The new passwords do not match.';
      return;
    }
    saving = true;
    try {
      session.set(
        await apiData(
          api.PUT('/v1/auth/password', {
            body: {
              current_password: currentPassword,
              new_password: newPassword,
            },
          }),
        ),
      );
      currentPassword = '';
      newPassword = '';
      confirmation = '';
      changed = true;
    } catch (failure) {
      error = message(failure);
    } finally {
      saving = false;
    }
  }
</script>

<svelte:head><title>{pageTitle('Account')}</title></svelte:head>
<main>
  <div class="page-heading"><h1>Account</h1></div>
  <AccessGate>
    <form
      class="settings-group"
      aria-labelledby="password-heading"
      onsubmit={submit}
    >
      <header class="settings-group-heading">
        <h2 id="password-heading">Change password</h2>
        <p>Other sessions will be signed out when you save.</p>
      </header>
      <div class="setting-row">
        <div class="setting-content">
          <label for="current-password">Current password</label>
          <Input
            id="current-password"
            name="current-password"
            type="password"
            autocomplete="current-password"
            bind:value={currentPassword}
            maxlength={1024}
            disabled={saving}
            required
          />
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-content">
          <label for="new-password">New password</label>
          <Input
            id="new-password"
            name="new-password"
            type="password"
            autocomplete="new-password"
            bind:value={newPassword}
            maxlength={1024}
            disabled={saving}
            required
          />
        </div>
      </div>
      <div class="setting-row">
        <div class="setting-content">
          <label for="confirm-password">Confirm new password</label>
          <Input
            id="confirm-password"
            name="confirm-password"
            type="password"
            autocomplete="new-password"
            bind:value={confirmation}
            maxlength={1024}
            disabled={saving}
            required
          />
        </div>
      </div>
      <div class="setting-row password-actions">
        <Button variant="default" type="submit" disabled={saving}>
          {saving ? 'Changing password…' : 'Change password'}
        </Button>
        {#if error}<p class="error" role="alert">{error}</p>
        {:else if changed}<p class="success" role="status">Password changed.</p>
        {/if}
      </div>
    </form>
  </AccessGate>
</main>

<style>
  .password-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px;
  }
  .success {
    color: var(--success);
  }
</style>
