<!-- Согласие больше не менять сервер у туннеля, добавленного пользователем. -->
<script lang="ts">
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { release } from './adoptApi';
	import { notifyFailed } from './controls.svelte';
	import type { WarpRow } from './rows';
	import type { FreeVpnState } from './state.svelte';

	interface Props {
		st: FreeVpnState;
		row: WarpRow;
		onclose: () => void;
	}

	let { st, row, onclose }: Props = $props();

	let busy = $state(false);

	async function confirm(): Promise<void> {
		busy = true;
		try {
			await release(row.id);
			onclose();
		} catch (e) {
			notifyFailed(e);
			busy = false;
		}
		await st.reloadTunnels();
		await st.reload();
	}
</script>

<ConfirmModal
	open
	title={m.m_freevpn_release_title({ name: row.name })}
	message={m.m_freevpn_release_message()}
	confirmLabel={m.m_freevpn_release_confirm()}
	variant="primary"
	{busy}
	onConfirm={confirm}
	onClose={onclose}
/>
