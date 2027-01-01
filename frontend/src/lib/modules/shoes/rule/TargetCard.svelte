<!-- Карточка «Куда» — у правила и у «Всего остального». -->
<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { m } from '$lib/i18n';
	import { kindOf } from '../model';
	import TargetPicker from './TargetPicker.svelte';

	let props: Omit<ComponentProps<typeof TargetPicker>, 'labelledby'> = $props();
</script>

<PageCard id="rule-target" title={m.m_shoes_rule_where()}>
	<TargetPicker {...props} labelledby="card-rule-target" />
	{#if props.tunnels?.every((t) => kindOf(t.id) !== 'tunnel')}
		<div class="kv-links"><a href="/tunnels">{m.m_shoes_tunnel_create()}</a></div>
	{/if}
</PageCard>
