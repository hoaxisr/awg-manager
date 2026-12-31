<!-- Удаление сервера: из «Настроек» и из плашки «нет на роутере». -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { notifyDeleteFailure } from '$lib/utils/failure';
	import type { ServerDraft } from './draft.svelte';
	import type { ServerView } from './types';

	let { open, server, draft, onclose }: { open: boolean; server: ServerView; draft: ServerDraft; onclose: () => void } = $props();

	async function remove() {
		const removed = await draft.remove();
		onclose();
		if (removed) await goto('/servers/wireguard');
		else notifyDeleteFailure(server.name, draft.removing.error);
	}
</script>

<ConfirmModal
	{open}
	title={m.m_awgserver_delete_server_title({ name: server.name })}
	message={m.m_awgserver_delete_server_text({ count: server.peers.length })}
	busy={draft.removing.busy}
	onConfirm={remove}
	onClose={onclose}
/>
