<!-- Серверы DNS, которые не отвечают Shoes (B102). Отказ снимает первый же ответ, а без запросов он стоит: пугать рано. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import Notice from '$lib/components/routing/Notice.svelte';
	import type { ShoesState } from './api';
	import { silentDnsText } from './errors';

	let { state: s }: { state: ShoesState } = $props();

	/** Без Fake DNS имена правил узнаёт сам роутер, у Shoes спрашивают только те, кому это прописали. */
	const noFake = $derived(s.dnsRedirect?.reason === 'no_fake_dns');

	const means = (servers: string) =>
		servers === 'router' ? m.m_shoes_dns_silent_router_text() : noFake ? m.m_shoes_dns_silent_asked_text() : m.m_shoes_dns_silent_text();
</script>

{#each s.silentDns ?? [] as silent (silent.servers)}
	<Notice tone="warn" text={means(silent.servers)}>{silentDnsText(silent)}</Notice>
{/each}
