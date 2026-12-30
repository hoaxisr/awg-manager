<!-- QR-код и `.conf` клиента. Монтируется на каждое открытие; текст с ключами живёт только пока окно открыто. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { Button, Modal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { saveConf } from '$lib/utils/saveConf';
	import { failureText } from '$lib/utils/failure';
	import { getPeerConf } from './api';
	import { qrDataUrl } from './qr';
	import type { PeerView } from './types';

	let { server, peer, onclose }: { server: string; peer: PeerView; onclose: () => void } = $props();

	let conf = $state.raw<string>();
	/** `null` — в код не помещается. */
	let image = $state.raw<string | null>();
	let error = $state('');

	onMount(async () => {
		try {
			conf = await getPeerConf(server, peer.id);
		} catch (e) {
			error = failureText(m.m_awgserver_conf_failed(), e);
			return;
		}
		try {
			image = await qrDataUrl(conf);
		} catch (e) {
			error = failureText(m.m_awgserver_qr_failed(), e);
		}
	});
</script>

<Modal open title={peer.name} size="sm" {onclose}>
	<div class="qr">
		{#if error}
			<Plate tone="error" role="alert">{error}</Plate>
		{/if}
		{#if image}
			<img src={image} alt={m.m_awgserver_qr_alt()} />
			<p>{m.m_awgserver_qr_hint()}</p>
		{:else if image === null}
			<p role="status">{m.m_awgserver_qr_too_big()}</p>
		{:else if !error}
			<p role="status">{m.m_awgserver_conf_loading()}</p>
		{/if}
	</div>
	{#snippet actions()}
		<Button size="md" disabled={!conf} onclick={() => conf && void copyNotify(conf)}>{m.common_copy()}</Button>
		<Button size="md" variant="primary" disabled={!conf} onclick={() => conf && saveConf(peer.name, conf)}>
			{m.m_awgserver_download()}
		</Button>
	{/snippet}
</Modal>

<style>
	.qr {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 12px;
		text-align: center;
	}

	/* Код читается только чёрным по белому — и в тёмной теме. */
	img {
		width: min(320px, 100%);
		aspect-ratio: 1;
		background: #fff;
	}

	p {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-secondary);
	}
</style>
