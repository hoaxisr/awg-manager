<!-- Дополнительные настройки ProtonVPN: путь, аккаунт и ключ, удаление. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, KvRow } from '$lib/components/ui';
	import type { ProtonControls } from './proton.svelte';
	import type { ProtonAccount } from './protonApi';
	import { longDate, type VpnRow } from './rows';

	interface Props {
		controls: ProtonControls;
		account: ProtonAccount;
		/** Нет — подключения нет. */
		row?: VpnRow;
		/** Через что идёт подключение. */
		wan: string;
		/** Через что идут запросы к Proton. */
		via: string;
		onvia: () => void;
		onimport: () => void;
	}

	let { controls, account, row, wan, via, onvia, onimport }: Props = $props();

	const free = $derived(account.source === 'free');
	const busy = $derived(controls.acting !== null);
	let asking = $state<'rekey' | 'guest' | 'delete' | null>(null);

	const keeps = $derived(row ? m.m_freevpn_proton_rekey_keeps({ name: row.name }) : '');
	const question = $derived(
		{
			rekey: { title: m.m_freevpn_proton_rekey_title(), message: m.m_freevpn_proton_rekey_message(), secondary: keeps, confirm: m.m_freevpn_proton_rekey(), act: controls.rekey },
			guest: { title: m.m_freevpn_proton_guest_title(), message: m.m_freevpn_proton_guest_warning(), secondary: keeps, confirm: m.m_freevpn_proton_login(), act: controls.rekey },
			delete: { title: m.m_freevpn_proton_delete_title(), message: free ? m.m_freevpn_proton_delete_free() : m.m_freevpn_proton_delete_custom(), secondary: '', confirm: m.common_delete(), act: controls.remove },
		}[asking ?? 'rekey'],
	);

	async function confirm(): Promise<void> {
		await question.act();
		asking = null;
	}
</script>

{#if row}
	<div class="kv-sub">
		<h3 class="kv-sub-title">{m.m_freevpn_group_connection()}</h3>
		<KvRow label={m.m_freevpn_proton_through()}>
			{wan}
			<a class="kv-link" href="/tunnels/{encodeURIComponent(row.id)}?tab=routing">{m.common_edit()}</a>
		</KvRow>
	</div>
{/if}

<div class="kv-sub">
	<h3 class="kv-sub-title">{m.m_freevpn_group_account()}</h3>
	<KvRow label={m.m_freevpn_proton_source()} value={free ? m.m_freevpn_proton_source_free() : m.m_freevpn_proton_source_custom()} />
	{#if row?.addressV4}<KvRow label={m.m_freevpn_address()} value={row.addressV4} />{/if}
	{#if account.certExpiresUnix}
		<KvRow label={m.m_freevpn_proton_key_until()}>
			<span>{longDate(account.certExpiresUnix)}</span>
			{#if account.hasSession && !account.expired}<span class="kv-muted">{m.m_freevpn_proton_key_auto()}</span>{/if}
		</KvRow>
	{/if}
	<KvRow label={m.m_freevpn_proton_list()}>
		<span>{m.m_freevpn_proton_list_count({ count: account.servers.length })}</span>
		{#if account.serversAtUnix}<span class="kv-muted">{m.m_freevpn_proton_list_at({ date: longDate(account.serversAtUnix) })}</span>{/if}
	</KvRow>
	{#if free}
		<KvRow label={m.m_freevpn_proton_via()}>
			{via}
			<Button variant="link" disabled={busy} onclick={onvia}>{m.common_edit()}</Button>
		</KvRow>
	{/if}
	<div class="kv-actions">
		{#if free}
			{#if account.hasSession}
				<Button size="md" loading={controls.acting === 'refresh'} disabled={busy} onclick={() => controls.refresh()}>{m.m_freevpn_proton_refresh()}</Button>
			{/if}
			<Button size="md" disabled={busy} onclick={() => (asking = 'rekey')}>{m.m_freevpn_proton_rekey()}</Button>
		{:else}
			<Button size="md" disabled={busy} onclick={onimport}>{m.m_freevpn_proton_import_again()}</Button>
		{/if}
	</div>
	<div class="kv-links">
		{#if free}
			<Button variant="link" disabled={busy} onclick={onimport}>{m.m_freevpn_proton_import_open()}</Button>
		{:else}
			<Button variant="link" disabled={busy} onclick={() => (asking = 'guest')}>{m.m_freevpn_proton_guest_instead()}</Button>
		{/if}
	</div>
</div>

<div class="kv-sub">
	<h3 class="kv-sub-title">{m.m_freevpn_proton_delete_group()}</h3>
	<p class="kv-desc">
		{#if row}
			{m.m_freevpn_proton_delete_blocked({ name: row.name })}
			<a class="kv-link" href="/tunnels/{encodeURIComponent(row.id)}">{m.m_freevpn_proton_delete_open()}</a>
		{:else}
			{free ? m.m_freevpn_proton_delete_free() : m.m_freevpn_proton_delete_custom()}
		{/if}
	</p>
	<div class="kv-actions">
		<Button variant="danger" size="md" disabled={busy || row !== undefined} onclick={() => (asking = 'delete')}>{m.m_freevpn_proton_delete()}</Button>
	</div>
</div>

<ConfirmModal
	open={asking !== null}
	title={question.title}
	message={question.message}
	secondary={question.secondary}
	confirmLabel={question.confirm}
	variant={asking === 'delete' ? 'danger' : 'primary'}
	{busy}
	onConfirm={confirm}
	onClose={() => (asking = null)}
/>

<style>
	.kv-desc .kv-link {
		font-size: inherit;
	}
</style>
