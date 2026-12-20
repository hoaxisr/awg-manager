<script lang="ts">
	import { m } from '$lib/i18n';
	import type { WireguardServerConfig, WireguardServerPeerConfig, ASCParams, ASCParamsExtended } from '$lib/types';
	import { untrack } from 'svelte';
	import { Modal, Button, Dropdown } from '$lib/components/ui';
	import { asc3ConfLines, headerProtectionKey } from '$lib/utils/asc3Conf';

	interface Props {
		open: boolean;
		serverConfig: WireguardServerConfig;
		peer: WireguardServerPeerConfig;
		ascParams: ASCParams | null;
		/** Хост для Endpoint (адрес для клиентов сервера, KeenDNS или WAN IP); пусто — неизвестен. */
		endpointHost: string;
		/**
		 * LAN-адрес роутера — тот же дефолт DNS, что подставляет бэкенд (#933).
		 * Пусто — строки DNS в файле не будет: подставлять адрес сервера
		 * внутри туннеля мы перестали, он давал третий ответ на один вопрос.
		 */
		routerIP?: string;
		/** Выбор клиента в окне («Конфигурация по ключу» из раздела сервера); `peer` — выбранный сначала. */
		peers?: WireguardServerPeerConfig[];
		onclose: () => void;
	}

	let { open = $bindable(false), serverConfig, peer: initialPeer, ascParams, endpointHost, routerIP = '', peers, onclose }: Props = $props();

	let privateKey = $state('');
	let selectedKey = $state(untrack(() => initialPeer.publicKey));
	const peer = $derived(peers?.find((p) => p.publicKey === selectedKey) ?? initialPeer);

	function generateConf(): string {
		const lines: string[] = [
			'[Interface]',
			`PrivateKey = ${privateKey}`,
			`Address = ${peer.address}/32`,
			`MTU = ${serverConfig.mtu}`,
		];
		// DNS — LAN-адрес роутера, ровно как у бэкендовых генераторов (#933).
		// Не определился — строки нет: пустого значения в файле быть не должно.
		if (routerIP) lines.splice(3, 0, `DNS = ${routerIP}`);

		// Сигнатуры (I1-I5) здесь нет: она принадлежит пиру (CONTEXT.md
		// «Сигнатура AWG»), а этот генератор открывается как раз для пиров,
		// чьих ключей у нас нет. Jc == 0 и нет защиты заголовков — сервер без
		// обфускации: числовые параметры в конфиг не пишем, как и на бэкенде.
		// ASC 3.x с Jc == 0 легален, и без S/H/HP клиент не подключится (F685).
		if (ascParams && (ascParams.jc > 0 || headerProtectionKey(ascParams))) {
			lines.push(`Jc = ${ascParams.jc}`);
			lines.push(`Jmin = ${ascParams.jmin}`);
			lines.push(`Jmax = ${ascParams.jmax}`);
			lines.push(`S1 = ${ascParams.s1}`);
			lines.push(`S2 = ${ascParams.s2}`);
			// Пустой H — номер типа сообщения, как signature.HeaderOrDefault: строка
			// `H1 = ` роняет весь `awg setconf` (F167).
			lines.push(`H1 = ${ascParams.h1 || '1'}`);
			lines.push(`H2 = ${ascParams.h2 || '2'}`);
			lines.push(`H3 = ${ascParams.h3 || '3'}`);
			lines.push(`H4 = ${ascParams.h4 || '4'}`);
			const ext = ascParams as ASCParamsExtended;
			if (ext.s3 > 0 || ext.s4 > 0) {
				lines.push(`S3 = ${ext.s3}`);
				lines.push(`S4 = ${ext.s4}`);
			}
			lines.push(...asc3ConfLines(ascParams));
		}

		lines.push('');
		lines.push('[Peer]');
		lines.push(`PublicKey = ${serverConfig.publicKey}`);
		if (peer.presharedKey) {
			lines.push(`PresharedKey = ${peer.presharedKey}`);
		}
		lines.push(`AllowedIPs = 0.0.0.0/0, ::/0`);
		lines.push(`Endpoint = ${endpointHost}:${serverConfig.listenPort}`);
		lines.push(`PersistentKeepalive = 25`);

		return lines.join('\n') + '\n';
	}

	function download() {
		const conf = generateConf();
		const blob = new Blob([conf], { type: 'text/plain' });
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = `${peer.description || 'peer'}.conf`;
		a.click();
		URL.revokeObjectURL(url);
	}

	// Без хоста строка Endpoint была бы «:порт» — такой .conf не нужен.
	let preview = $derived(privateKey && endpointHost ? generateConf() : '');
</script>

<Modal {open} title={m.servers_confgen_title({ peer: peer.description || m.servers_confgen_peer_fallback() })} size="lg" {onclose}>
	<div class="conf-form">
		{#if peers}
			<Dropdown
				label={m.servers_wg_confgen_peer()}
				value={selectedKey}
				options={peers.map((p) => ({ value: p.publicKey, label: p.description ? `${p.description} — ${p.address}` : p.address }))}
				fullWidth
				onchange={(v) => {
					// Ключ одного клиента не должен попасть в .conf другого.
					if (v !== selectedKey) privateKey = '';
					selectedKey = v;
				}}
			/>
		{/if}
		<div class="form-field">
			<label class="field-label" for="private-key">{m.servers_confgen_private_key_label()}</label>
			<input
				id="private-key"
				type="text"
				class="field-input"
				placeholder={m.servers_confgen_private_key_placeholder()}
				bind:value={privateKey}
				autocomplete="off"
				spellcheck="false"
			/>
			<p class="form-hint">{m.servers_confgen_private_key_hint()}</p>
		</div>

		{#if !endpointHost}
			<p class="field-callout-warn">{m.servers_wg_confgen_no_endpoint()}</p>
		{/if}
		<div class="conf-info">
			<div class="info-row">
				<span class="info-label">{m.servers_confgen_client_address()}</span>
				<span class="info-value">{peer.address}/32</span>
			</div>
			<div class="info-row">
				<span class="info-label">Endpoint</span>
				<span class="info-value">{endpointHost ? `${endpointHost}:${serverConfig.listenPort}` : '—'}</span>
			</div>
			<div class="info-row">
				<span class="info-label">MTU</span>
				<span class="info-value">{serverConfig.mtu}</span>
			</div>
			<div class="info-row">
				<span class="info-label">PresharedKey</span>
				<span class="info-value">{peer.presharedKey ? m.servers_confgen_yes() : m.servers_confgen_no()}</span>
			</div>
			{#if ascParams}
				<div class="info-row">
					<span class="info-label">ASC (AWG)</span>
					<span class="info-value">Jc={ascParams.jc} Jmin={ascParams.jmin} Jmax={ascParams.jmax}</span>
				</div>
			{/if}
		</div>

		{#if preview}
			<div class="preview-section">
				<span class="field-label">{m.servers_confgen_preview()}</span>
				<pre class="conf-preview">{preview}</pre>
			</div>
		{/if}
	</div>

	{#snippet actions()}
		<Button variant="secondary" size="md" onclick={onclose}>{m.common_cancel()}</Button>
		<Button variant="primary" size="md" onclick={download} disabled={!privateKey.trim() || !endpointHost}>
			{m.servers_confgen_download()}
		</Button>
	{/snippet}
</Modal>

<style>
	.conf-form {
		display: flex;
		flex-direction: column;
		gap: 1rem;
	}

	.form-field {
		display: flex;
		flex-direction: column;
		gap: 0.375rem;
	}

	.conf-info {
		display: flex;
		flex-direction: column;
		gap: 0.375rem;
		padding: 0.75rem;
		background: var(--bg-tertiary);
		border-radius: var(--radius);
	}

	.info-row {
		display: flex;
		justify-content: space-between;
		align-items: center;
		font-size: 0.8125rem;
	}

	.info-label {
		color: var(--text-muted);
	}

	.info-value {
		font-family: var(--font-mono, monospace);
		color: var(--text-secondary);
	}

	.preview-section {
		display: flex;
		flex-direction: column;
		gap: 0.375rem;
	}

	.conf-preview {
		padding: 0.75rem;
		background: var(--bg-primary);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		font-family: var(--font-mono, monospace);
		font-size: 0.75rem;
		line-height: 1.5;
		overflow-x: auto;
		white-space: pre;
		color: var(--text-secondary);
		margin: 0;
	}
</style>
