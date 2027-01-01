<!-- Группы по всему отобранному; раскрытая показывает свои строки на месте. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { formatBytes, glueUnits } from '$lib/utils/format';
	import type { Group, Row } from './api';
	import { PAGE, type Open } from './state.svelte';

	interface Props {
		groups: Group[];
		open: Record<string, Open>;
		busy: Set<string>;
		ontoggle: (key: string) => void;
		onmore: (key: string) => void;
		rows: Snippet<[Row[]]>;
	}

	let { groups, open, busy, ontoggle, onmore, rows }: Props = $props();

	const total = (g: Group) =>
		`${g.count.toLocaleString(locale.current)} · ${glueUnits(`↓ ${formatBytes(g.bytesIn, 1)} · ↑ ${formatBytes(g.bytesOut, 1)}`)}`;
</script>

<ul class="conn-groups">
	{#each groups as g (g.key)}
		{@const got = open[g.key]}
		<li>
			<div class="conn-group">
				<Button variant="link" class="conn-group-name" ariaExpanded={!!got} disabled={busy.has(g.key)} onclick={() => ontoggle(g.key)}>
					<span aria-hidden="true">{got ? '▾' : '▸'}</span>
					<b>{g.name}</b>
					{#if g.sub}<span class="kv-mono kv-muted">{g.sub}</span>{/if}
				</Button>
				<span class="kv-muted">{total(g)}</span>
			</div>
			{#if got}
				{@render rows(got.rows)}
				{#if got.rows.length < got.total}
					<div class="more">
						<Button variant="link" disabled={busy.has(g.key)} onclick={() => onmore(g.key)}>
							{m.m_connections_more({ next: Math.min(PAGE, got.total - got.rows.length), left: got.total - got.rows.length })}
						</Button>
					</div>
				{/if}
			{/if}
		</li>
	{/each}
</ul>

<style>
	.conn-groups {
		margin: 12px 0 0;
		padding: 0;
		list-style: none;
		border-top: 1px solid var(--color-border);
	}

	li {
		border-bottom: 1px solid var(--color-border);
	}

	li :global(.kv-table) {
		margin-top: 0;
	}

	.conn-group {
		display: flex;
		align-items: center;
		justify-content: space-between;
		flex-wrap: wrap;
		gap: 4px 12px;
		padding: 10px 12px;
		background: var(--color-bg-tertiary);
	}

	.conn-group :global(.conn-group-name) {
		color: var(--color-text-primary);
		text-align: left;
		overflow-wrap: anywhere;
		min-width: 0;
	}

	.more {
		padding: 10px 12px;
	}
</style>
