<!-- «Способы обхода»: сколько каких и окна о них. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Strategy, StrategyFile } from './desyncTypes';

	export type Window = 'builtin' | 'own' | 'files' | 'find' | 'add';

	interface Props {
		/** `null` — ещё не прочитаны. */
		strategies: Strategy[] | null;
		files: StrategyFile[] | null;
		readonly: boolean;
		onopen: (window: Window) => void;
	}

	let { strategies, files, readonly, onopen }: Props = $props();

	const count = (...kinds: Strategy['kind'][]) => strategies?.filter((s) => kinds.includes(s.kind)).length ?? 0;
	const rows = $derived<[Window, string, string | undefined][]>([
		['builtin', m.m_firc_ways_builtin(), strategies ? m.m_firc_ways_builtin_count({ sites: count('golden', 'silver'), quic: count('quic') }) : undefined],
		['own', m.m_firc_ways_own(), strategies ? m.m_firc_ways_own_count({ count: count('user') }) : undefined],
		['files', m.m_firc_ways_files(), files ? m.m_firc_files_count({ count: files.length }) : undefined],
	]);
</script>

<PageCard id="ways" title={m.m_firc_card_ways()}>
	<div class="head-free">
	{#each rows as [window, title, note] (window)}
		<CardRow {title} {note}>
			<Button variant="link" ariaLabel={m.m_firc_open_named({ name: title })} onclick={() => onopen(window)}>{m.m_firc_open()}</Button>
		</CardRow>
	{/each}
	</div>
	{#if !readonly}
		<div class="kv-actions">
			<Button size="md" variant="outline-primary" onclick={() => onopen('find')}>{m.m_firc_find_open()}</Button>
			<Button size="md" variant="outline-primary" onclick={() => onopen('add')}>{m.m_firc_add_open()}</Button>
		</div>
	{/if}
</PageCard>

<style>
	/* Заголовок уже отделён отступом: черта над первой строкой лишняя. */
	.head-free > :global(.row:first-child) {
		border-top: 0;
	}

	@media (max-width: 760px) {
		.kv-actions > :global(*) {
			flex: 1 1 auto;
		}
	}
</style>
