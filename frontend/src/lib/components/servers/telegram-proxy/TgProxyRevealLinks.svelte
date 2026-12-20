<script lang="ts">
	// Колонка ссылок окна «Подключить Telegram»: веб-мост или прямой MTProto.
	import { m } from '$lib/i18n';
	import type { TgWebProxyConfig, TgWebProxyRevealData, TgUserRevealData, WebProxyLink } from '$lib/types';
	import { Dropdown, Input, type DropdownOption } from '$lib/components/ui';
	import { formatTelegramCarrierLabel } from '../external-access/connectionLabels';
	import TgProxySecretEditor from './TgProxySecretEditor.svelte';
	import { cleanEndpointDescription, getPresetMeta, inferEndpointPreset } from './tgProxyModel';

	interface Props {
		shareTab: 'webproxy' | 'mtproxy';
		revealData: TgWebProxyRevealData;
		activeUser: TgUserRevealData | TgWebProxyRevealData | null;
		activeEp: WebProxyLink | null;
		selectedWebProxyId: string;
		config: TgWebProxyConfig | null;
		secretInput: string;
		secretSaving: boolean;
		onselectendpoint: (id: string) => void;
		onregenerate: () => void;
		onsavesecret: () => void;
		oncopy: (text: string, label: string) => void;
	}

	let {
		shareTab,
		revealData,
		activeUser,
		activeEp,
		selectedWebProxyId,
		config,
		secretInput = $bindable(''),
		secretSaving,
		onselectendpoint,
		onregenerate,
		onsavesecret,
		oncopy,
	}: Props = $props();

	const webProxies = $derived(activeUser?.web_proxies || revealData.web_proxies || []);
	const endpointOptions = $derived<DropdownOption[]>(
		webProxies.map((ep) => ({
			value: ep.id,
			label: ep.hostname,
			description: [getPresetMeta(ep.preset || inferEndpointPreset(ep, config)).badge(), cleanEndpointDescription(ep.description)]
				.filter(Boolean)
				.join(' · '),
		})),
	);
</script>

{#snippet linkField(label: string, url: string, copyLabel: string, open: boolean)}
	<div class="reveal-link">
		<Input {label} value={url} readonly spellcheck={false} fullWidth />
		<div class="kv-links">
			<button type="button" class="kv-link" onclick={() => oncopy(url, copyLabel)}>{m.common_copy()}</button>
			{#if open && url}
				<a class="kv-link" href={url}>{m.servers_tg_open()}</a>
			{/if}
		</div>
	</div>
{/snippet}

{#snippet copyRow(label: string, value: string, copyLabel: string)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value kv-mono reveal-value">
			<span>{value}</span>
			<button type="button" class="kv-link" onclick={() => oncopy(value, copyLabel)}>{m.common_copy()}</button>
		</span>
	</div>
{/snippet}

<div class="reveal-links">
	{#if shareTab === 'webproxy'}
		<p class="kv-desc">{m.servers_tg_web_honest_note()}</p>

		{#if webProxies.length > 1}
			<Dropdown
				label={m.servers_tg_pick_domain()}
				value={selectedWebProxyId || webProxies[0].id}
				options={endpointOptions}
				fullWidth
				onchange={onselectendpoint}
			/>
		{/if}

		{@render linkField(
			m.servers_tg_link_tg_webproxy(),
			activeEp ? activeEp.tg_url : activeUser?.tg_url || '',
			m.servers_tg_label_link(),
			true,
		)}
		{@render linkField(
			m.servers_tg_link_tme_webproxy(),
			activeEp ? activeEp.tme_url : activeUser?.tme_url || '',
			m.servers_tg_label_web_link(),
			false,
		)}
		{@render linkField(
			m.servers_tg_link_bridge({ carrier: formatTelegramCarrierLabel(activeEp?.carrier_mode || config?.carrier_mode) }),
			activeEp ? activeEp.bridge_url : activeUser?.bridge_url || '',
			m.servers_tg_label_bridge(),
			false,
		)}
		<TgProxySecretEditor bind:value={secretInput} saving={secretSaving} {onregenerate} onsave={onsavesecret} />
	{:else}
		{@render linkField(m.servers_tg_link_mtproxy(), activeUser?.mtproxy_url || '', m.servers_tg_label_mtproxy_link(), true)}
		{@render linkField(m.servers_tg_link_mtproxy_tme(), activeUser?.mtproxy_tme_url || '', m.servers_tg_label_tme_link(), false)}
		<div>
			{@render copyRow(m.servers_tg_label_server(), revealData.direct_host || '', m.servers_tg_label_server())}
			{@render copyRow(m.servers_tg_label_port(), String(revealData.direct_port || 8443), m.servers_tg_label_port())}
			{@render copyRow(
				m.servers_tg_label_secret(),
				activeUser?.mtproxy_secret || revealData.mtproxy_secret || '',
				m.servers_tg_label_secret(),
			)}
		</div>
		<TgProxySecretEditor bind:value={secretInput} saving={secretSaving} {onregenerate} onsave={onsavesecret} />
	{/if}
</div>

<style>
	.reveal-links {
		display: flex;
		flex-direction: column;
		gap: 14px;
		min-width: 0;
	}
	.reveal-link .kv-links {
		margin-top: 4px;
	}
	.reveal-value {
		flex-wrap: nowrap;
	}
	.reveal-value span {
		min-width: 0;
		overflow-wrap: anywhere;
	}
</style>
