<!-- Устройства, которые спрашивают адреса не у роутера: их сайты идут мимо правил. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { m } from '$lib/i18n';
	import { siteText } from '$lib/utils/hostName';
	import type { State } from './api';
	import { deviceText } from './words';

	let { rows }: { rows: State['ownDns'] } = $props();
</script>

{#if rows.length}
	<h2 class="kv-sub-title">{m.m_autolist_own_dns()}</h2>
	<p class="kv-desc">{m.m_autolist_own_dns_text()}</p>
	<div class="rows">
		{#each rows as { device, domain } (`${device.mac} ${domain}`)}
			<CardRow title={deviceText(device)} note={m.m_autolist_own_dns_row({ domain: siteText(domain) })} />
		{/each}
	</div>
{/if}

<style>
	.kv-sub-title {
		margin-top: 28px;
	}

	.rows {
		margin-top: 8px;
		font-size: 14px;
	}
</style>
