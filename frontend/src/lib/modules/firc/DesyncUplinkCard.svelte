<!-- «Подключение»: выход в интернет и запасной путь. Пишется сразу. -->
<script lang="ts">
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { DesyncStore } from './desync.svelte';
	import type { Bypass } from './desyncTypes';
	import { fallbackOptions, uplinkOptions, uplinkValue } from './desyncUplink';
	import type { TargetContext } from './targets';

	interface Props {
		store: DesyncStore;
		tunnel: Bypass;
		names: TargetContext;
		readonly: boolean;
	}

	let { store, tunnel, names, readonly }: Props = $props();
	const locked = $derived(readonly || store.pending.size > 0);
</script>

<PageCard id="uplink" title={m.m_firc_card_uplink()}>
	<div class="field">
		<Dropdown
			label={m.m_firc_uplink()}
			value={uplinkValue(tunnel)}
			options={uplinkOptions(tunnel, names)}
			disabled={locked}
			onchange={(v) => void store.setUplink(v)}
			fullWidth
		/>
	</div>
	<div class="field">
		<Dropdown
			label={m.m_firc_fallback()}
			value={tunnel.desyncFallback ?? ''}
			options={fallbackOptions(tunnel, names)}
			disabled={locked}
			onchange={(v) => void store.setFallback(v)}
			fullWidth
		/>
	</div>
</PageCard>

<style>
	.field {
		margin-top: 16px;
	}
</style>
