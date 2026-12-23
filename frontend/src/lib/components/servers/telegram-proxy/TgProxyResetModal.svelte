<script lang="ts">
	// Окно сброса Telegram-прокси к заводскому состоянию; по выбору — и доменов
	// KeenDNS Telegram. Монтируется при открытии: выбор каждый раз начинается с «нет».
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { SaveError } from '$lib/components/layout';
	import { Button, Modal, Toggle } from '$lib/components/ui';
	import { tgError } from './tgProxyModel';

	interface Props {
		onclose: () => void;
		/** Сброс прошёл: владелец забывает прежнее состояние и перечитывает данные. */
		ondone: () => Promise<void> | void;
	}

	let { onclose, ondone }: Props = $props();

	let deleteKeenDns = $state(false);
	let busy = $state(false);
	let error = $state.raw<unknown>(null);

	async function reset(): Promise<void> {
		if (busy) return;
		busy = true;
		error = null;
		try {
			const res = await api.resetTgWebProxy({ delete_keendns: deleteKeenDns });
			notifications.success(m.server_reset_tg_success());
			if (res.keendns_deleted?.length) {
				notifications.info(m.server_reset_keendns_deleted({ domains: res.keendns_deleted.join(', ') }));
			}
			if (res.keendns_skipped?.length) {
				notifications.warning(m.server_reset_keendns_skipped({ domains: res.keendns_skipped.join(', ') }));
			}
			if (res.warnings?.length) notifications.warning(res.warnings.join('; '));
			onclose();
			await ondone();
		} catch (e) {
			error = tgError(e);
		} finally {
			busy = false;
		}
	}
</script>

<Modal
	open
	title={m.server_reset_tg_modal_title()}
	description={m.server_reset_tg_modal_body()}
	variant="editor"
	width="560px"
	closeOnBackdrop={false}
	onclose={() => !busy && onclose()}
>
	<Toggle
		label={m.server_reset_tg_keendns_label()}
		help={m.server_reset_tg_keendns_hint()}
		checked={deleteKeenDns}
		disabled={busy}
		onchange={(v) => (deleteKeenDns = v)}
	/>
	<SaveError title={m.servers_reset_failed()} {error} />

	{#snippet actions()}
		<Button variant="danger" onclick={reset} loading={busy}>{m.server_reset_confirm_button()}</Button>
		<Button variant="ghost" disabled={busy} onclick={onclose}>{m.common_cancel()}</Button>
	{/snippet}
</Modal>
