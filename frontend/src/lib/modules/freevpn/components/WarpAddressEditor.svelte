<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, EditorShell, Input } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { setWarpAddress, type PublicWarpAccount, type TunnelTarget } from '../api';
	import { warpErrorCause } from '../errors';
	import { parseTunnelIpv4 } from '../warpForms';
	import WarpIpv4Notice from './WarpIpv4Notice.svelte';

	interface Props {
		account: PublicWarpAccount;
		targets: readonly TunnelTarget[];
		usedIpv4: readonly string[];
		onclose: () => void;
		onchanged: () => void | Promise<void>;
	}

	let { account, targets, usedIpv4, onclose, onchanged }: Props = $props();

	const saved = untrack(
		() => parseTunnelIpv4(account.addressV4 || '172.16.0.2')?.normalized ?? '172.16.0.2',
	);
	let value = $state(saved);
	let busy = $state(false);

	const parsed = $derived(parseTunnelIpv4(value));
	const dirty = $derived(parsed ? parsed.normalized !== saved : value.trim() !== saved);

	async function save(e?: SubmitEvent): Promise<void> {
		e?.preventDefault();
		if (!parsed || !dirty) return;
		busy = true;
		try {
			await setWarpAddress(parsed.normalized);
			notifications.success(m.warpscout_ipv4_saved());
			onclose();
			await onchanged();
		} catch (err) {
			notifyActionFailure(m.save_error_title(), warpErrorCause(err));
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
			help={m.m_freevpn_ipv4_hint()}
			id="freevpn-acct-ipv4"
			type="text"
			placeholder="172.16.0.2"
			autocomplete="off"
			fullWidth
			bind:value
		/>
		<WarpIpv4Notice {value} {targets} {usedIpv4} onsuggest={(ip) => (value = ip)} />
	</form>
	{#snippet actions(cancel)}
		<Button variant="primary" onclick={() => save()} loading={busy} disabled={!parsed || !dirty}>
			{m.common_save()}
		</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

<style>
	.editor-form {
		display: flex;
		flex-direction: column;
		gap: 10px;
	}
</style>
