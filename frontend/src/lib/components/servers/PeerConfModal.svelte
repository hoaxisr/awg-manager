<script lang="ts">
	import { m } from '$lib/i18n';
	import { Modal, Button } from '$lib/components/ui';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { notifyFailure } from '$lib/utils/failure';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import QRCode from 'qrcode';

	interface Props {
		open: boolean;
		serverId: string;
		pubkey: string;
		peerName: string;
		kind?: 'managed' | 'system';
		/** Начать с QR-кода (новый клиент), а не с текста. */
		qrFirst?: boolean;
		onclose: () => void;
	}

	let { open = $bindable(false), serverId, pubkey, peerName, kind = 'managed', qrFirst = false, onclose }: Props = $props();

	let conf = $state('');
	let loading = $state(false);
	let showQR = $state(false);
	let qrDataUrl = $state('');
	let qrGenerating = $state(false);
	let loadedForKey = $state('');

	function confLoadKey(): string {
		return `${serverId}\0${pubkey}\0${kind}`;
	}

	// Load once per open cycle / peer — polling updates on the servers page
	// re-run parent effects and would otherwise flash "Загрузка..." and reset QR.
	$effect(() => {
		if (!open || !pubkey) {
			if (!open) loadedForKey = '';
			return;
		}
		const key = confLoadKey();
		if (loadedForKey === key) return;
		loadedForKey = key;
		showQR = false;
		qrDataUrl = '';
		void loadConf();
	});

	async function loadConf() {
		loading = true;
		try {
			conf = kind === 'system'
				? await api.getSystemServerPeerConf(serverId, pubkey)
				: await api.getManagedPeerConf(serverId, pubkey);
		} catch (e) {
			notifyFailure((reason) => m.servers_conf_load_failed_reason({ name: peerName, reason }), e);
			conf = '';
		} finally {
			loading = false;
		}
		if (qrFirst && conf) await toggleQR();
	}

	async function toggleQR() {
		if (showQR) {
			showQR = false;
			return;
		}
		if (!qrDataUrl) {
			qrGenerating = true;
			try {
				qrDataUrl = await QRCode.toDataURL(conf, {
					width: 512,
					margin: 2,
					errorCorrectionLevel: 'L',
					color: { dark: '#000000', light: '#ffffff' }
				});
			} catch {
				// Строку библиотека отвергает только по объёму, а порог зависит
				// от режима кодирования, не от байтов: порог по размеру (2900)
				// называл «ошибкой генерации» и не тот отказ (F178). Число —
				// размер самой конфигурации, как у ссылки (LinkBox).
				notifications.error(m.servers_conf_qr_too_large({ size: new Blob([conf]).size }), 8000);
				return;
			} finally {
				qrGenerating = false;
			}
		}
		showQR = true;
	}

	function downloadConf() {
		const name = peerName || 'peer';
		const safeName = name.replace(/[^a-zA-Z0-9а-яА-Я_-]/g, '_');
		const blob = new Blob([conf], { type: 'text/plain' });
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = `${safeName}.conf`;
		a.click();
		URL.revokeObjectURL(url);
	}

	async function copyConf() {
		if (await copyToClipboard(conf)) {
			notifications.success(m.common_copied());
		} else {
			notifications.error(m.diag_about_copy_failed());
		}
	}
</script>

<Modal {open} title={m.servers_conf_title({ name: peerName })} description={m.servers_wg_conf_desc()} variant="editor" width="560px" {onclose}>
	{#if loading}
		<div class="loading">{m.tunnels_loading()}</div>
	{:else if conf}
		{#if showQR && qrDataUrl}
			<div class="qr-container">
				<img src={qrDataUrl} alt={m.servers_conf_qr_alt()} class="qr-image" />
				<span class="qr-hint">{m.servers_conf_qr_hint()}</span>
			</div>
		{:else}
			<pre class="conf-preview">{conf}</pre>
		{/if}
	{:else}
		<div class="loading">{m.servers_conf_no_data()}</div>
	{/if}

	{#snippet actions()}
		<Button variant="primary" onclick={downloadConf} disabled={!conf}>
			{m.servers_confgen_download()}
		</Button>
		<Button variant="secondary" onclick={copyConf} disabled={!conf}>
			{m.common_copy()}
		</Button>
		<Button variant="secondary" onclick={toggleQR} disabled={!conf} loading={qrGenerating}>
			{showQR ? m.servers_conf_show_conf() : m.servers_conf_show_qr()}
		</Button>
	{/snippet}
</Modal>

<style>
	.conf-preview {
		margin: 0;
		padding: 12px;
		max-height: 400px;
		overflow-y: auto;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		font-family: var(--font-mono);
		font-size: 12px;
		line-height: 1.5;
		white-space: pre-wrap;
		word-break: break-all;
		color: var(--color-text-primary);
	}

	.loading {
		padding: 2rem;
		text-align: center;
		color: var(--color-text-muted);
	}

	.qr-container {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.75rem;
		padding: 1.5rem;
	}

	.qr-image {
		width: min(360px, 100%);
		aspect-ratio: 1 / 1;
		height: auto;
		object-fit: contain;
		border-radius: 8px;
		image-rendering: pixelated;
	}

	@media (max-width: 640px) {
		.qr-container {
			padding: 1rem;
		}

		.qr-image {
			width: min(320px, 100%);
		}
	}

	.qr-hint {
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
