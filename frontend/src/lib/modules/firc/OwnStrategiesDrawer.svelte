<!-- Свои способы: что открывают, где закреплены; проверить на сайтах и удалить. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import Details from '$lib/components/routing/Details.svelte';
	import MoveButtons, { focusMoved } from '$lib/components/routing/MoveButtons.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, ConfirmModal, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { tick } from 'svelte';
	import type { DesyncStore } from './desync.svelte';
	import type { Strategy } from './desyncTypes';
	import { errorView } from './errors';
	import { itemsOf } from './ownOrder';
	import { describe } from './strategyDetails';
	import { refusedWay } from './strategyReasons';
	import { partWords } from './strategyWords';

	interface Props {
		store: DesyncStore;
		readonly: boolean;
		oncheck: (text: string) => void;
		onclose: () => void;
	}

	let { store, readonly, oncheck, onclose }: Props = $props();

	const own = $derived((store.strategies ?? []).filter((s) => s.kind === 'user'));
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	let removing = $state.raw<Strategy | null>(null);

	/** У файла с негодным именем нет `id`: в порядке ему нет места. */
	const ordered = $derived(own.filter((s) => s.id));
	const items = $derived(itemsOf(ordered.map((s) => s.name), store.order));
	let rows = $state<HTMLElement>();

	async function move(moved: string, by: -1 | 1) {
		await store.moveOrder(moved, by);
		await tick();
		// По имени: после отказа строка осталась на месте.
		focusMoved(rows?.children[items.indexOf(moved)], by);
	}

	function statusOf(s: Strategy): { note?: string; bad?: string } {
		if (s.error) return { bad: refusedWay(s).text };
		const words = [partWords(s.parts)];
		const { won = 0, tried = 0, names = [] } = s.stats ?? {};
		if (won) words.push(m.m_firc_own_opens({ names: names.slice(0, 3).join(', '), count: won }));
		else if (tried) words.push(m.m_firc_own_none({ count: tried }));
		if (s.groups?.length) words.push(m.m_firc_own_pinned({ groups: s.groups.join(', ') }));
		return { note: words.filter(Boolean).join('. ') };
	}
</script>

{#snippet row(s: Strategy, at?: number)}
	<CardRow title={s.name} {...statusOf(s)}>
		{#snippet below()}
			{#if s.error}<Details text={refusedWay(s).raw} />{:else}<Details plain text={describe(s.parts)} />{/if}
		{/snippet}
		{#if !readonly}
			{#if at !== undefined}
				<MoveButtons
					up={m.m_firc_own_up({ name: s.name })}
					down={m.m_firc_own_down({ name: s.name })}
					first={at === 0}
					last={at === items.length - 1}
					disabled={store.pending.size > 0}
					onmove={(by) => void move(s.name, by)}
				/>
			{/if}
			{#if s.text && !s.error}
				<Button variant="link" ariaLabel={m.m_firc_own_check_named({ name: s.name })} onclick={() => oncheck(s.text!)}>
					{m.m_firc_own_check()}
				</Button>
			{/if}
			<Button variant="link-danger" ariaLabel={m.m_firc_own_delete_named({ name: s.name })} disabled={store.pending.size > 0} onclick={() => (removing = s)}>
				{m.common_delete()}
			</Button>
		{/if}
	</CardRow>
{/snippet}

<SideDrawer open title={m.m_firc_ways_own()} onClose={onclose}>
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
	{#if ordered.length}
		<p class="kv-muted">{store.order ? m.m_firc_own_order() : m.m_firc_own_order_auto()}</p>
		<div class="ordered" bind:this={rows}>
			{#each items as name, i (name ?? '')}
				{#if name === null}
					<p class="builtin">{m.m_firc_own_builtin_here()}</p>
				{:else}
					{@render row(ordered.find((s) => s.name === name)!, i)}
				{/if}
			{/each}
		</div>
		{#if store.order && !readonly}
			<div class="kv-actions">
				<Button variant="link" disabled={store.pending.size > 0} onclick={() => void store.setOrder({ above: [], below: [] })}>{m.m_firc_own_auto()}</Button>
			</div>
		{/if}
	{/if}
	{#each own.filter((s) => !s.id) as s (s.name)}
		{@render row(s)}
	{/each}
	{#if store.strategies && !own.length}<p class="kv-muted">{m.m_firc_own_empty()}</p>{/if}
	{#if store.strategiesError}<Notice tone="warn">{m.m_firc_ways_failed()}</Notice>{/if}
</SideDrawer>

<ConfirmModal
	open={removing !== null}
	title={m.m_firc_own_delete_title({ name: removing?.name ?? '' })}
	message={m.m_firc_own_delete_text()}
	onConfirm={() => {
		const { name } = removing!;
		removing = null;
		void store.deleteStrategy(name);
	}}
	onClose={() => (removing = null)}
/>

<style>
	/* Телефон: стрелки и действия — строкой под текстом, иначе от него остаётся узкий столбик. */
	@media (max-width: 760px) {
		.ordered :global(.row) {
			flex-wrap: wrap;
			row-gap: 4px;
		}

		.ordered :global(.row > .text) {
			flex-basis: 100%;
		}
	}

	.builtin {
		margin: 0;
		padding: 9px 0;
		border-top: 1px solid var(--color-border);
		text-align: center;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
