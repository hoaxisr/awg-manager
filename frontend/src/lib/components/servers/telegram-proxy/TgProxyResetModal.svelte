<script lang="ts">
	// Окно сброса Telegram-прокси к заводскому состоянию; по выбору — и доменов
	// KeenDNS Telegram. Монтируется при открытии: выбор каждый раз начинается с «нет».
	import { api } from '$lib/api/client';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { Button, Modal, Toggle } from '$lib/components/ui';
	import { tgErrorText } from './tgProxyModel';

	interface Props {
		onclose: () => void;
		/** Сброс прошёл: владелец забывает прежнее состояние и перечитывает данные. */
		ondone: () => Promise<void> | void;
	}

	let { onclose, ondone }: Props = $props();

	let deleteKeenDns = $state(false);
	let busy = $state(false);
	let error = $state<UiText>('');

	async function reset(): Promise<void> {
		if (busy) return;
		busy = true;
		error = '';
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
			const msg = tgErrorText(e, m.common_error());
			error = () => m.servers_tg_save_failed({ error: msg });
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
	{#if error}
		<p class="field-callout-warn" role="alert">{uiText(error)}</p>
	{/if}

	{#snippet actions()}
		<Button variant="danger" onclick={reset} loading={busy}>{m.server_reset_confirm_button()}</Button>
		<Button variant="ghost" disabled={busy} onclick={onclose}>{m.common_cancel()}</Button>
	{/snippet}
</Modal>
