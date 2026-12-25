<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, Card } from '$lib/components/ui';
	import type { ActionRequest, PublicTelegramUser } from './api';
	import UserRow from './UserRow.svelte';

	interface Props {
		users: PublicTelegramUser[];
		busy: boolean;
		revealingId: string | null;
		legacyActive: boolean;
		legacySecretMasked: string;
		legacyExpiresAt: string;
		onAction: (req: ActionRequest) => Promise<boolean>;
		onReveal: (userId: string) => void;
	}

	let {
		users,
		busy,
		revealingId,
		legacyActive,
		legacySecretMasked,
		legacyExpiresAt,
		onAction,
		onReveal,
	}: Props = $props();

	let newRemark = $state('');
	let newSecret = $state('');
	let confirmRotate = $state(false);

	async function createUser() {
		if (busy) return;
		const req: ActionRequest = { action: 'create_user' };
		const remark = newRemark.trim();
		const secret = newSecret.trim();
		if (remark !== '') req.remark = remark;
		if (secret !== '') req.secret = secret;
		const ok = await onAction(req);
		newSecret = '';
		if (ok) newRemark = '';
	}

	async function rotateSecret() {
		if (busy) return;
		await onAction({ action: 'rotate_secret' });
		confirmRotate = false;
	}

	async function revokeLegacy() {
		if (busy) return;
		await onAction({ action: 'revoke_legacy' });
	}
</script>

<Card>
	<div class="flex flex-col gap-3">
		<h2 class="text-lg font-semibold">{m.m_telegram_engine_users_title()}</h2>

		{#if users.length === 0}
			<p class="text-sm opacity-70">{m.m_telegram_engine_users_empty()}</p>
		{/if}
		{#each users as user (user.id)}
			<UserRow {user} {busy} revealing={revealingId === user.id} {onAction} {onReveal} />
		{/each}

		<div class="flex flex-col gap-2 rounded border p-3">
			<h3 class="font-medium">{m.m_telegram_engine_user_create_title()}</h3>
			<div class="grid gap-3 sm:grid-cols-2">
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_user_remark()}</span>
					<input type="text" autocomplete="off" disabled={busy} bind:value={newRemark} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_user_secret_optional()}</span>
					<input
						type="password"
						autocomplete="new-password"
						disabled={busy}
						placeholder={m.m_telegram_engine_user_secret_auto()}
						bind:value={newSecret}
					/>
				</label>
			</div>
			<div>
				<Button type="button" disabled={busy} onclick={createUser}>
					{m.m_telegram_engine_user_create()}
				</Button>
			</div>
		</div>

		<div class="flex flex-col gap-2 rounded border p-3">
			<h3 class="font-medium">{m.m_telegram_engine_default_secret_title()}</h3>
			{#if legacyActive}
				<p class="text-sm">
					{m.m_telegram_engine_legacy_active()}
					{#if legacySecretMasked}
						· {m.m_telegram_engine_user_secret_masked()}: {legacySecretMasked}
					{/if}
					{#if legacyExpiresAt}
						· {m.m_telegram_engine_legacy_expires()}: {legacyExpiresAt}
					{/if}
				</p>
				<div>
					<Button type="button" disabled={busy} onclick={revokeLegacy}>
						{m.m_telegram_engine_legacy_revoke()}
					</Button>
				</div>
			{/if}
			{#if !confirmRotate}
				<Button type="button" disabled={busy} onclick={() => (confirmRotate = true)}>
					{m.m_telegram_engine_rotate_secret()}
				</Button>
			{:else}
				<div class="flex flex-wrap items-center gap-2" role="group">
					<span>{m.m_telegram_engine_rotate_confirm_text()}</span>
					<Button type="button" disabled={busy} onclick={rotateSecret}>
						{m.m_telegram_engine_rotate_confirm()}
					</Button>
					<Button type="button" disabled={busy} onclick={() => (confirmRotate = false)}>
						{m.m_telegram_engine_cancel()}
					</Button>
				</div>
			{/if}
		</div>
	</div>
</Card>
