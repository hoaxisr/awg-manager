<script lang="ts">
	import { m } from '$lib/i18n';
	import type { WireguardServerConfig, WireguardServerPeerConfig, ASCParams, ASCParamsExtended } from '$lib/types';
	import { untrack } from 'svelte';
	import { Modal, Button, Dropdown, Input } from '$lib/components/ui';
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

<Modal
	{open}
	title={m.servers_confgen_title({ peer: peer.description || m.servers_confgen_peer_fallback() })}
	description={m.servers_confgen_private_key_hint()}
	variant="editor"
	width="640px"
	{onclose}
>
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
		<Input
			id="private-key"
			label={m.servers_confgen_private_key_label()}
			placeholder={m.servers_confgen_private_key_placeholder()}
			autocomplete="off"
			spellcheck={false}
			fullWidth
			bind:value={privateKey}
		/>

		{#if !endpointHost}
			<p class="field-callout-warn">{m.servers_wg_confgen_no_endpoint()}</p>
		{/if}
		<div>
			<div class="kv-row">
				<span class="kv-label">{m.servers_confgen_client_address()}</span>
				<span class="kv-value kv-mono">{peer.address}/32</span>
			</div>
			<div class="kv-row">
				<span class="kv-label">Endpoint</span>
				<span class="kv-value kv-mono">{endpointHost ? `${endpointHost}:${serverConfig.listenPort}` : '—'}</span>
			</div>
			<div class="kv-row">
				<span class="kv-label">MTU</span>
				<span class="kv-value kv-mono">{serverConfig.mtu}</span>
			</div>
			<div class="kv-row">
				<span class="kv-label">PresharedKey</span>
				<span class="kv-value">{peer.presharedKey ? m.servers_confgen_yes() : m.servers_confgen_no()}</span>
			</div>
			{#if ascParams}
				<div class="kv-row">
					<span class="kv-label">ASC (AWG)</span>
					<span class="kv-value kv-mono">Jc={ascParams.jc} Jmin={ascParams.jmin} Jmax={ascParams.jmax}</span>
				</div>
			{/if}
		</div>

		{#if preview}
			<div class="preview-section">
				<h3 class="editor-group-title">{m.servers_confgen_preview()}</h3>
				<pre class="conf-preview">{preview}</pre>
			</div>
		{/if}
	</div>

	{#snippet actions()}
		<Button variant="primary" onclick={download} disabled={!privateKey.trim() || !endpointHost}>
			{m.servers_confgen_download()}
		</Button>
		<Button variant="ghost" onclick={onclose}>{m.common_cancel()}</Button>
	{/snippet}
</Modal>

<style>
	.conf-form {
		display: flex;
		flex-direction: column;
		gap: 18px;
	}

	.preview-section {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}

	.conf-preview {
		margin: 0;
		padding: 12px;
		overflow-x: auto;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		font-family: var(--font-mono);
		font-size: 12px;
		line-height: 1.5;
		white-space: pre;
		color: var(--color-text-primary);
	}
</style>
