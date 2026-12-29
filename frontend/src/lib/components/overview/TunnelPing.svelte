<!-- Пинг в строке туннеля: лента последних проверок и задержка последней. -->
<script lang="ts">
	import ChecksStrip from '$lib/components/tunnels/ChecksStrip.svelte';
	import type { CheckEntry, TunnelCheck } from '$lib/api/tunnels';
	import { formatLocale } from '$lib/i18n';
	import { latencyText } from '$lib/utils/latencyText';
	import Latency from './Latency.svelte';

	interface Props {
		check: TunnelCheck;
		/** `undefined` — журнал не прочитан: без ленты. */
		entries: CheckEntry[] | undefined;
	}

	let { check, entries }: Props = $props();

	const latency = $derived(latencyText(check));
	const silent = $derived(latency !== '' && !check.last?.ok && check.last?.latencyMs === undefined);
</script>

<Latency text={latency} {silent}>
	{#if entries}
		<!-- На паузе проверки не идут: прежние столбцы выдали бы себя за нынешние. -->
		<ChecksStrip entries={check.state === 'paused' ? [] : entries} locale={formatLocale()} compact blank />
	{/if}
</Latency>
