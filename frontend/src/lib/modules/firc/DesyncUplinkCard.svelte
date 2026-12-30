<!-- «Подключение»: выход в интернет и запасной путь. Пишется сразу. -->
<script lang="ts">
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { DesyncStore } from './desync.svelte';
	import { fallbackOptions, uplinkOptions } from './desyncUplink';
	import type { TargetContext } from './targets';
	import type { TunnelConfig } from './tunnelTypes';
	import { parseUplink, uplinkValue } from './uplinkChoice';

	interface Props {
		store: DesyncStore;
		tunnel: TunnelConfig;
		names: TargetContext;
		readonly: boolean;
	}

	let { store, tunnel, names, readonly }: Props = $props();
	const locked = $derived(readonly || store.proxies.saving);
</script>

<PageCard id="uplink" title={m.m_firc_card_uplink()}>
	<div class="field">
		<Dropdown
			label={m.m_firc_desync_uplink()}
			value={uplinkValue(tunnel.uplink)}
			options={uplinkOptions(tunnel, names)}
			disabled={locked}
			onchange={(v) => void store.proxies.change(tunnel.id, { uplink: parseUplink(v) })}
			fullWidth
		/>
	</div>
	<div class="field">
		<Dropdown
			label={m.m_firc_fallback()}
			help={m.m_firc_fallback_help()}
			value={tunnel.desyncFallback ?? ''}
			options={fallbackOptions(tunnel, names)}
			disabled={locked}
			onchange={(v) => void store.proxies.change(tunnel.id, { desyncFallback: v || undefined })}
			fullWidth
		/>
	</div>
</PageCard>

<style>
	.field {
		margin-top: 16px;
	}
</style>
