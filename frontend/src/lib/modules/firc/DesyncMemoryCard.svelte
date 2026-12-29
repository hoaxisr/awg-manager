<!-- «Что сработало»: имя, протокол и способ, который у него сейчас ведёт. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, ConfirmModal, Input, RowMenu, RowMenuItem, StatusDot } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import { formatRelativeTime } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';
	import type { DesyncStore } from './desync.svelte';
	import { rowsOf, type Line } from './desyncRows';
	import { errorView } from './errors';

	interface Props {
		store: DesyncStore;
		/** Название запасного пути. */
		fallback?: string;
		readonly: boolean;
	}

	let { store, fallback, readonly }: Props = $props();

	let query = $state('');
	const memory = $derived(store.memory);
	const lines = $derived(rowsOf(memory?.keys ?? [], store.strategies ?? [], fallback, query));
	const writing = $derived(store.pending.has('memory'));
	const lost = $derived(store.memoryError === null ? null : errorView(store.memoryError));
	/** Все строки отдаёт только работающий обход. */
	const more = $derived(!store.all && memory?.full === true && store.up);

	let asking = $state.raw<{ title: string; message: string; label: string; yes: () => unknown } | null>(null);

	function search(value: string) {
		query = value;
		// Искать среди 32 из многих — не найти то, что есть.
		if (value && more) void store.showAll(true);
		else if (!value && store.all) void store.showAll(false);
	}

	const forget = (l: Line) =>
		(asking = {
			title: m.m_firc_forget_title({ name: l.key }),
			message: m.m_firc_forget_text(),
			label: m.m_firc_search_again(),
			yes: () => store.forget(l.key, l.proto),
		});
	const clear = () =>
		(asking = { title: m.m_firc_clear_title(), message: m.m_firc_clear_text(), label: m.m_firc_clear(), yes: store.clear });
</script>

<div class="memory">
<PageCard id="memory" title={m.m_firc_card_memory()} desc={m.m_firc_memory_desc()}>
	{#snippet actions()}
		<div class="find">
			<Input type="search" ariaLabel={m.m_firc_memory_find()} placeholder={m.m_firc_memory_find()} value={query} oninput={search} fullWidth />
		</div>
	{/snippet}
	{#if lost}<Notice tone="warn" details={lost.details}>{m.m_firc_memory_lost()}</Notice>{/if}
	{#each lines as line (`${line.proto} ${line.key}`)}
		<CardRow title={line.proto === 'quic' ? `${line.key} · QUIC` : line.key} note={line.bad ? undefined : line.note} bad={line.bad ? line.note : undefined}>
			{#snippet lead()}<EntityIcon name={line.icon} />{/snippet}
			<span class="when">{formatRelativeTime(new Date(line.at * 1000), serverNow())}</span>
			<span class="count" title={m.m_firc_wins()}><StatusDot variant="success" /><span class="sr-only">{m.m_firc_wins()}</span>{line.wins}</span>
			<span class="count" title={m.m_firc_losses()}><StatusDot variant="error" /><span class="sr-only">{m.m_firc_losses()}</span>{line.losses}</span>
			{#if !readonly}
				<RowMenu ariaLabel={m.m_firc_row_menu({ name: line.key })}>
					{#snippet menu(close)}
						<RowMenuItem {close} disabled={writing || !store.up} onclick={() => forget(line)}>{m.m_firc_search_again()}</RowMenuItem>
					{/snippet}
				</RowMenu>
			{/if}
		</CardRow>
	{:else}
		{#if memory}<p class="kv-muted">{query ? m.common_nothing_found() : m.m_firc_memory_none()}</p>{/if}
	{/each}
	<div class="kv-links">
		{#if more || store.all}
			<Button variant="link" onclick={() => void store.showAll(!store.all)}>
				{store.all ? m.m_firc_show_less() : m.m_firc_show_all()}
			</Button>
		{/if}
		<!-- Выключенному процесс не нужен, а снимка у него нет: кнопка есть всегда. -->
		{#if !readonly && (memory?.keys.length || store.tunnel?.enable === false)}
			<Button variant="link" class="kv-link-danger" disabled={writing} onclick={clear}>{m.m_firc_clear()}</Button>
		{/if}
	</div>
</PageCard>
</div>

<ConfirmModal
	open={asking !== null}
	title={asking?.title ?? ''}
	message={asking?.message ?? ''}
	confirmLabel={asking?.label}
	onConfirm={() => {
		const yes = asking!.yes;
		asking = null;
		void yes();
	}}
	onClose={() => (asking = null)}
/>

<style>
	/* Дата — только пока имени и способу хватает места: ширина карточки, а не окна. */
	.memory {
		container-type: inline-size;
	}

	.find {
		width: 190px;
		min-width: 0;
	}

	.when {
		color: var(--color-text-muted);
		white-space: nowrap;
	}

	.count {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		min-width: 3em;
		color: var(--color-text-muted);
	}

	@container (max-width: 480px) {
		.when {
			display: none;
		}

		.find {
			width: 50%;
		}
	}
</style>
