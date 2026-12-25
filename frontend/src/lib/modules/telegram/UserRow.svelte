<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import type { ActionRequest, PublicTelegramUser } from './api';

	interface Props {
		user: PublicTelegramUser;
		busy: boolean;
		revealing: boolean;
		onAction: (req: ActionRequest) => Promise<boolean>;
		onReveal: (userId: string) => void;
	}

	let { user, busy, revealing, onAction, onReveal }: Props = $props();

	let remark = $state(untrack(() => user.remark));
	let enabled = $state(untrack(() => user.enabled));
	let serverRemark = untrack(() => user.remark);
	let serverEnabled = untrack(() => user.enabled);
	let secret = $state('');
	let regenerate = $state(false);
	let confirmDelete = $state(false);

	$effect(() => {
		// Несохранённые правки строки при SSE-инвалидации не затираются (MODULES.md §6).
		const nextRemark = user.remark;
		const nextEnabled = user.enabled;
		untrack(() => {
			if (remark === serverRemark) remark = nextRemark;
			if (enabled === serverEnabled) enabled = nextEnabled;
			serverRemark = nextRemark;
			serverEnabled = nextEnabled;
		});
	});

	async function save() {
		if (busy) return;
		const nextRemark = remark.trim();
		const nextEnabled = enabled;
		const req: ActionRequest = {
			action: 'update_user',
			userId: user.id,
			remark: nextRemark,
			enabled: nextEnabled,
		};
		if (secret.trim() !== '') req.secret = secret.trim();
		if (regenerate) req.regenerateSecret = true;
		const ok = await onAction(req);
		if (ok) {
			remark = nextRemark;
			serverRemark = nextRemark;
			serverEnabled = nextEnabled;
		}
		// Секрет не остаётся в состоянии формы после попытки сохранения.
		secret = '';
		regenerate = false;
	}

	async function toggleEnabled() {
		if (busy) return;
		await onAction({ action: 'update_user', userId: user.id, enabled: !user.enabled });
	}

	async function confirmDeleteUser() {
		if (busy) return;
		const ok = await onAction({ action: 'delete_user', userId: user.id });
		if (ok) confirmDelete = false;
	}
</script>

<div class="flex flex-col gap-2 rounded border p-3">
	<div class="flex flex-wrap items-center justify-between gap-2">
		<div class="text-sm">
			<span class="font-medium">{user.id}</span>
			<span class="opacity-70"> · {user.enabled ? m.m_telegram_engine_user_enabled() : m.m_telegram_engine_user_disabled()}</span>
		</div>
		<div class="flex flex-wrap gap-2">
			<Button type="button" disabled={busy} onclick={() => onReveal(user.id)} loading={revealing}>
				{m.m_telegram_engine_user_reveal()}
			</Button>
			<Button type="button" disabled={busy} onclick={toggleEnabled}>
				{user.enabled ? m.m_telegram_engine_user_disable() : m.m_telegram_engine_user_enable()}
			</Button>
		</div>
	</div>
	<p class="text-sm opacity-70">
		{m.m_telegram_engine_user_secret_masked()}: {user.secretMasked || '—'}
		{#if user.createdAt}
			· {m.m_telegram_engine_user_created()}: {user.createdAt}
		{/if}
	</p>
	<div class="grid gap-3 sm:grid-cols-2">
		<label class="flex flex-col gap-1">
			<span>{m.m_telegram_engine_user_remark()}</span>
			<input type="text" autocomplete="off" disabled={busy} bind:value={remark} />
		</label>
		<label class="flex flex-col gap-1">
			<span>{m.m_telegram_engine_user_new_secret()}</span>
			<input
				type="password"
				autocomplete="new-password"
				disabled={busy}
				placeholder={m.m_telegram_engine_secret_keep_placeholder()}
				bind:value={secret}
			/>
		</label>
	</div>
	<div class="flex flex-wrap items-center gap-3">
		<label class="flex items-center gap-2">
			<input type="checkbox" disabled={busy} bind:checked={enabled} />
			<span>{m.m_telegram_engine_user_enabled_label()}</span>
		</label>
		<label class="flex items-center gap-2">
			<input type="checkbox" disabled={busy} bind:checked={regenerate} />
			<span>{m.m_telegram_engine_user_regenerate_secret()}</span>
		</label>
		<Button type="button" disabled={busy} onclick={save}>
			{m.m_telegram_engine_save()}
		</Button>
		{#if !confirmDelete}
			<Button type="button" disabled={busy} onclick={() => (confirmDelete = true)}>
				{m.m_telegram_engine_delete()}
			</Button>
		{/if}
	</div>
	{#if confirmDelete}
		<div class="flex flex-wrap items-center gap-2 rounded border p-2" role="group">
			<span>{m.m_telegram_engine_delete_confirm_text()}</span>
			<Button type="button" disabled={busy} onclick={confirmDeleteUser}>
				{m.m_telegram_engine_delete_confirm()}
			</Button>
			<Button type="button" disabled={busy} onclick={() => (confirmDelete = false)}>
				{m.m_telegram_engine_cancel()}
			</Button>
		</div>
	{/if}
</div>
