<!-- Встроенные способы: что каждый делает и проверка на сайтах. Выбирает их обход сам или правило группы. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import Details from '$lib/components/routing/Details.svelte';
	import { Button, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CheckProgress from './CheckProgress.svelte';
	import type { CheckStore } from './checkStore.svelte';
	import CheckTable from './CheckTable.svelte';
	import type { Strategy } from './desyncTypes';
	import SitesField, { Sites } from './SitesField.svelte';
	import { describe } from './strategyDetails';
	import { partWords, wayName } from './strategyWords';

	interface Props {
		strategies: Strategy[];
		check: CheckStore;
		/** Включённый обход, через который проверять. */
		tunnel?: string;
		readonly: boolean;
		onclose: () => void;
	}

	let { strategies, check, tunnel, readonly, onclose }: Props = $props();

	const sites = new Sites();
	/** Способ, который проверяли из открытого окна: отказ `fircd` показывается под ним. */
	let asked = $state<string>();
	const at = $derived(asked ?? check.way);

	const parts = $derived([
		[m.m_firc_ways_for_sites(), strategies.filter((s) => s.kind === 'golden' || s.kind === 'silver')] as const,
		[m.m_firc_ways_for_quic(), strategies.filter((s) => s.kind === 'quic')] as const,
	]);

	function start(id: string) {
		asked = id;
		sites.save();
		void check.begin({ tunnel, sites: sites.hosts!, builtin: [id] });
	}
</script>

{#snippet progress()}
	<CheckProgress store={check} mode="check" builtin />
{/snippet}

<SideDrawer open title={m.m_firc_ways_builtin()} width={720} onClose={onclose}>
	{#if !readonly}
		<SitesField {sites} />
		{#if !at}{@render progress()}{/if}
	{/if}
	{#each parts as [title, rows] (title)}
		<h3 class="kv-title">{title}</h3>
		{#each rows as row (row.id)}
			<CardRow title={wayName(row.id)} note={partWords(row.parts) || undefined}>
				{#snippet below()}<Details plain text={describe(row.parts)} />{/snippet}
				{#if !readonly}
					<Button
						variant="link"
						ariaLabel={m.m_firc_own_check_named({ name: wayName(row.id) })}
						disabled={!sites.hosts || check.running || check.pending.size > 0}
						onclick={() => start(row.id)}
					>
						{m.m_firc_own_check()}
					</Button>
				{/if}
			</CardRow>
			{#if row.id === at}
				{@render progress()}
				{#if check.way === row.id}<CheckTable check={check.check!} nameOf={() => wayName(row.id)} />{/if}
			{/if}
		{/each}
	{/each}
</SideDrawer>

<style>
	h3 {
		margin: 12px 0 4px;
		font-size: 15px;
	}
</style>
