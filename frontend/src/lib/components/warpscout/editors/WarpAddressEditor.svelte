<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Input, EditorShell } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import type { WarpAccount, WarpTunnelRef } from '$lib/types/warpscout';
	import WarpIpv4Notice from '../WarpIpv4Notice.svelte';
	import { parseTunnelIpv4, warpCause } from '../warpscoutUi';

	interface Props {
		account: WarpAccount;
		targets: WarpTunnelRef[];
		usedIpv4: string[];
		onclose: () => void;
		onchanged: () => void | Promise<void>;
	}

	let { account, targets, usedIpv4, onclose, onchanged }: Props = $props();

	// Окно монтируется при открытии: черновик — копия сохранённого на этот момент,
	// обновления аккаунта под открытым окном его не трогают.
	const saved = untrack(
		() => parseTunnelIpv4(account.addressV4 || '172.16.0.2')?.normalized ?? '172.16.0.2',
	);
	let value = $state(saved);
	let busy = $state(false);

	const parsed = $derived(parseTunnelIpv4(value));
	const dirty = $derived(!!parsed ? parsed.normalized !== saved : value.trim() !== saved);

	async function save(e?: SubmitEvent): Promise<void> {
		e?.preventDefault();
		if (!parsed || !dirty) return;
		busy = true;
		try {
			await api.warpscoutSetAddress(parsed.normalized);
			notifications.success(m.warpscout_ipv4_saved());
			onclose();
			await onchanged();
		} catch (err) {
			notifyActionFailure(m.save_error_title(), warpCause(err));
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={m.freevpn_acct_change_address()}
	description={m.freevpn_drawer_desc_address()}
	{dirty}
	locked={busy}
	{onclose}
>
	<form class="editor-form" onsubmit={save}>
		<Input
			label={m.warpscout_acct_ipv4()}
			help={m.warpscout_ipv4_hint()}
			id="warp-acct-ipv4"
			type="text"
			placeholder="172.16.0.2"
			autocomplete="off"
			fullWidth
			bind:value
		/>
		<WarpIpv4Notice
			{value}
			{targets}
			{usedIpv4}
			onsuggest={(ip) => (value = ip)}
		/>
	</form>
	{#snippet actions(cancel)}
		<Button
			variant="primary"
			onclick={() => save()}
			loading={busy}
			disabled={!parsed || !dirty}
		>
			{m.common_save()}
		</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.editor-form {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}
</style>
