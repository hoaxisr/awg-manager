<!-- «Откуда узлы» у обоих движков: подписки и ссылки с расходом и отказами. -->
<script lang="ts" module>
	export interface SourceRow {
		key: string;
		icon: 'file' | 'globe';
		title: string;
		note: string;
		/** Доля израсходованного, 0…1, и она же словами. */
		usage?: { share: number | null; text: string; tone?: 'warn' | 'bad' };
		/** Почему не загрузилась. */
		bad?: string;
		/** Есть что обновить прямо сейчас. */
		refreshable?: boolean;
	}
</script>

<script lang="ts">
	import { Button, ConfirmModal, RowMenu, RowMenuItem } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import CardRow from '../CardRow.svelte';
	import PageCard from '../PageCard.svelte';

	interface Props {
		rows: SourceRow[];
		readonly?: boolean;
		/** Обновление подписок идёт. */
		refreshing?: boolean;
		problem?: string;
		onadd: () => void;
		onopen: (key: string) => void;
		onrefresh: () => void;
		onremove: (key: string) => void;
	}

	let { rows, readonly = false, refreshing = false, problem, onadd, onopen, onrefresh, onremove }: Props = $props();

	let removing = $state.raw<SourceRow | null>(null);
</script>

<PageCard id="sources" title={m.m_proxy_sources()} {problem}>
	{#snippet actions()}
		{#if !readonly}<Button size="md" onclick={onadd}>{m.common_add()}</Button>{/if}
	{/snippet}
	{#each rows as row (row.key)}
		<CardRow
			title={row.title}
			note={row.note}
			bad={row.bad}
			onopen={readonly ? undefined : () => onopen(row.key)}
		>
			{#snippet lead()}<EntityIcon name={row.icon} size={32} />{/snippet}
			{#snippet below()}
				{#if row.usage}
					{#if row.usage.share !== null}
						<div class="meter"><i class={row.usage.tone} style:width="{Math.min(100, row.usage.share * 100)}%"></i></div>
					{/if}
					<small class={row.usage.tone}>{row.usage.text}</small>
				{/if}
			{/snippet}
			{#if !readonly}
				{#snippet menu(close: () => void)}
					{#if row.refreshable}
						<RowMenuItem {close} disabled={refreshing} onclick={onrefresh}>{m.m_proxy_refresh()}</RowMenuItem>
					{/if}
					<RowMenuItem {close} onclick={() => onopen(row.key)}>{m.m_proxy_edit()}</RowMenuItem>
					<RowMenuItem {close} danger divider onclick={() => (removing = row)}>{m.common_delete()}</RowMenuItem>
				{/snippet}
				<RowMenu ariaLabel={m.m_proxy_menu({ name: row.title })} {menu} />
			{/if}
		</CardRow>
	{:else}
		<p class="kv-muted">{m.m_proxy_no_sources()}</p>
	{/each}
</PageCard>

<ConfirmModal
	open={removing !== null}
	title={m.m_proxy_source_delete_title({ name: removing?.title ?? '' })}
	message={m.m_proxy_source_delete_text()}
	confirmLabel={m.common_delete()}
	variant="danger"
	onConfirm={() => {
		const key = removing!.key;
		removing = null;
		onremove(key);
	}}
	onClose={() => (removing = null)}
/>

<style>
	.meter {
		height: 6px;
		margin-top: 6px;
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		overflow: hidden;
	}

	i {
		display: block;
		height: 100%;
		background: var(--color-accent);
	}

	i.warn {
		background: var(--color-warning);
	}

	i.bad {
		background: var(--color-error);
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.warn {
		color: var(--color-warning);
	}

	small.bad {
		color: var(--color-error);
	}
</style>
