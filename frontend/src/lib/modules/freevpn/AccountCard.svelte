<!-- Аккаунт Cloudflare, пока подключений WARP нет: его можно заменить и удалить. -->
<script lang="ts">
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { deleteAccount, registerAccount } from './accountApi';
	import { apiErrorMessage } from './errors';
	import { longDate, planText } from './rows';
	import type { FreeVpnState } from './state.svelte';
	import type { WarpWindows } from './warpWindows.svelte';

	interface Props {
		st: FreeVpnState;
		windows: WarpWindows;
		busy: boolean;
	}

	let { st, windows, busy }: Props = $props();

	const account = $derived(st.data?.account);
	let asking = $state<'replace' | 'delete' | null>(null);
	let working = $state(false);

	/** Модуль называет подключения, которые держат аккаунт. */
	function refusal(e: unknown): string {
		const names = e instanceof ApiError && e.code === 'freevpn.key_in_use' ? (e.details?.tunnels as string[] | undefined) : undefined;
		return names?.length ? m.m_freevpn_account_held({ names: names.join(', ') }) : apiErrorMessage(e);
	}

	async function run(): Promise<void> {
		const what = asking;
		asking = null;
		working = true;
		try {
			await (what === 'delete' ? deleteAccount() : registerAccount(true));
		} catch (e) {
			notifications.error(refusal(e));
		}
		await st.reload();
		working = false;
	}
</script>

{#if !account}
	<div class="kv-links">
		<Button variant="link" disabled={busy} onclick={() => windows.show('import')}>{m.m_freevpn_account_own()}</Button>
	</div>
{:else}
	<p class="kv-desc">{m.m_freevpn_account_kept()}</p>
	<div class="kv-row">
		<span class="kv-label">{m.m_freevpn_plan()}</span>
		<span class="kv-value">{planText(account)}</span>
	</div>
	{#if account.createdAtUnix}
		<div class="kv-row">
			<span class="kv-label">{m.m_freevpn_registered()}</span>
			<span class="kv-value">{longDate(account.createdAtUnix)}</span>
		</div>
	{/if}
	<div class="kv-links">
		{#if account.hasToken}
			<Button variant="link" disabled={busy || working} onclick={() => windows.show('license')}>{m.m_freevpn_license_enter()}</Button>
		{/if}
		<Button variant="link" disabled={busy || working} onclick={() => (asking = 'replace')}>{m.m_freevpn_account_replace()}</Button>
		<Button variant="link" disabled={busy || working} onclick={() => windows.show('import')}>{m.m_freevpn_account_import()}</Button>
		<Button variant="link-danger" disabled={busy || working} onclick={() => (asking = 'delete')}>{m.common_delete()}</Button>
	</div>
{/if}

<ConfirmModal
	open={asking !== null}
	title={asking === 'delete' ? m.m_freevpn_account_delete_title() : m.m_freevpn_account_replace_title()}
	message={asking === 'delete' ? m.m_freevpn_account_delete_message() : m.m_freevpn_account_replace_message()}
	confirmLabel={asking === 'delete' ? m.common_delete() : m.m_freevpn_account_replace()}
	variant={asking === 'delete' ? 'danger' : 'primary'}
	onConfirm={run}
	onClose={() => (asking = null)}
/>
