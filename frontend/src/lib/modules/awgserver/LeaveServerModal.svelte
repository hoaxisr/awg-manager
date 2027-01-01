<!-- Сервер уходит из панели: удаление (из «Настроек» и плашки «нет на роутере») или возврат принятого Keenetic. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { notifyActionFailure, notifyDeleteFailure } from '$lib/utils/failure';
	import type { ServerDraft } from './draft.svelte';
	import type { ServerView } from './types';

	interface Props {
		open: boolean;
		server: ServerView;
		draft: ServerDraft;
		release?: boolean;
		onclose: () => void;
	}

	let { open, server, draft, release = false, onclose }: Props = $props();

	async function leave() {
		// Закрытие окна меняет `release`: что делали, запоминаем до него.
		const back = release;
		const gone = await draft.remove(back);
		onclose();
		if (gone) await goto('/servers/wireguard');
		else if (back) notifyActionFailure(m.m_awgserver_release_failed(), draft.removing.error);
		else notifyDeleteFailure(server.name, draft.removing.error);
	}
</script>

<ConfirmModal
	{open}
	title={release ? m.m_awgserver_release_title({ name: server.name }) : m.m_awgserver_delete_server_title({ name: server.name })}
	message={release ? m.m_awgserver_release_text() : m.m_awgserver_delete_server_text({ count: server.peers.length })}
	secondary={release ? m.m_awgserver_release_keys() : undefined}
	confirmLabel={release ? m.m_awgserver_release_confirm() : undefined}
	busy={draft.removing.busy}
	onConfirm={leave}
	onClose={onclose}
/>
