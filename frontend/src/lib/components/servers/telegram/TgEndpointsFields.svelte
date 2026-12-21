<script lang="ts">
	// Группа «Домены веб-подключения» окна настроек Telegram: схема, домен,
	// описание и включение каждого домена. Правит черновик владельца.
	import { m } from '$lib/i18n';
	import { Dropdown, Input, Toggle, type DropdownOption } from '$lib/components/ui';
	import type { TgNetworkPreset, TgWebProxyConfig, WebProxyEndpoint } from '$lib/types';
	import { WEBPROXY_PRESETS, getPresetMeta, newEndpoint } from '../telegram-proxy/tgProxyModel';

	interface Props {
		endpoints: WebProxyEndpoint[];
		/** Сохранённый конфиг: сценарий и пресет для нового домена. */
		config: TgWebProxyConfig;
		disabled?: boolean;
	}

	let { endpoints = $bindable([]), config, disabled = false }: Props = $props();

	const presetOptions = $derived<DropdownOption<TgNetworkPreset>[]>(
		WEBPROXY_PRESETS.map((p) => ({ value: p.id, label: p.label(), description: `${p.subtitle()} — ${p.specs()}` })),
	);

	function setPreset(ep: WebProxyEndpoint, id: TgNetworkPreset): void {
		const meta = getPresetMeta(id);
		ep.preset = meta.id;
		ep.is_cdn = meta.is_cdn;
		ep.carrier_mode = meta.carrier_mode;
	}

	function add(): void {
		endpoints.push(newEndpoint({ ...config, endpoints }, endpoints.length));
	}
</script>

<h3 class="editor-group-title">{m.servers_tg_domains_title()}</h3>
<p class="kv-desc">{m.servers_tg_domains_desc()}</p>
{#each endpoints as ep, idx (ep.id || idx)}
	<div class="tg-endpoint">
		<div class="tg-endpoint-head">
			<b>
				{ep.hostname
					? m.servers_tg_domain_title_host({ n: idx + 1, host: ep.hostname })
					: m.servers_tg_domain_title({ n: idx + 1 })}
			</b>
			{#if endpoints.length > 1}
				<button type="button" class="kv-link kv-link-danger" {disabled} onclick={() => endpoints.splice(idx, 1)}>
					{m.servers_tg_domain_remove()}
				</button>
			{/if}
		</div>
		<Toggle label={m.servers_tg_domain_enabled()} checked={ep.enabled} {disabled} onchange={(v) => (ep.enabled = v)} />
		<Dropdown
			label={m.servers_tg_domain_scheme()}
			value={getPresetMeta(ep.preset).id}
			options={presetOptions}
			{disabled}
			fullWidth
			onchange={(v) => setPreset(ep, v)}
		/>
		<div class="tg-endpoint-grid">
			<Input
				label={m.servers_tg_domain_label()}
				placeholder="tg.example.com"
				spellcheck={false}
				{disabled}
				fullWidth
				bind:value={ep.hostname}
			/>
			<Input
				label={m.servers_tg_domain_desc_label()}
				placeholder={m.servers_tg_domain_primary()}
				{disabled}
				fullWidth
				value={ep.description ?? ''}
				oninput={(v) => (ep.description = v)}
			/>
		</div>
	</div>
{/each}
<button type="button" class="kv-link tg-endpoint-add" {disabled} onclick={add}>{m.servers_tg_domain_add()}</button>

<style>
	.tg-endpoint {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding-top: 12px;
		border-top: 1px solid var(--color-border);
	}
	.tg-endpoint-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
	}
	.tg-endpoint-head b {
		min-width: 0;
		font-weight: 600;
		overflow-wrap: anywhere;
		color: var(--color-text-primary);
	}
	.tg-endpoint-grid {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 2fr);
		gap: 12px;
	}
	.tg-endpoint-add {
		align-self: flex-start;
	}
	@media (max-width: 760px) {
		.tg-endpoint-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
