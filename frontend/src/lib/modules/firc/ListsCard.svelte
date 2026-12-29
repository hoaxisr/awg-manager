<!-- Готовые списки группы: что скачано, когда и что с ними сделать. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, RowMenu, RowMenuItem } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import { Request } from '$lib/utils/request.svelte';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { errorView } from './errors';
	import { syncList, type GroupEdit } from './groupsApi';
	import type { Group, GroupList } from './groupTypes';
	import ListRulesDrawer from './ListRulesDrawer.svelte';
	import { listRow } from './listRows';
	import { isSyncing, watchSync } from './listSync';
	import PageCard from '$lib/components/routing/PageCard.svelte';

	interface Props {
		/** С правками. */
		group: Group;
		saved: Group;
		/** Часы роутера, мс. */
		now: number;
		readonly: boolean;
		problem?: string;
		onedit: (change: GroupEdit) => void;
		/** Что стало со списками: ответ на «Обновить сейчас» и ход скачивания. */
		onlists: (lists: GroupList[]) => void;
		/** Без них кнопки и пункта меню нет. */
		onadd?: () => void;
		onchange?: (list: GroupList) => void;
	}

	let { group, saved, now, readonly, problem, onedit, onlists, onadd, onchange }: Props = $props();

	const lists = $derived(group.lists ?? []);
	const isSaved = (list: GroupList) => saved.lists?.some((l) => l.id === list.id) ?? false;

	const sync = new Request();
	const refusal = $derived(sync.error === null ? null : errorView(sync.error));
	let opened = $state.raw<GroupList | null>(null);

	const refresh = (list: GroupList) => sync.run(async () => onlists((await syncList(group.id, list.id)).lists ?? []));

	const syncing = $derived(saved.lists?.some(isSyncing) ?? false);
	const id = $derived(group.id);
	$effect(() => {
		if (syncing) return watchSync(id, (list) => onlists([list]));
	});
</script>

<PageCard id="lists" title={m.m_firc_card_lists()} {problem}>
	{#snippet actions()}
		{#if onadd && !readonly}<Button size="md" onclick={onadd}>{m.m_firc_list_add()}</Button>{/if}
	{/snippet}
	{#if refusal}<Notice tone="error" details={refusal.details}>{m.m_firc_sync_failed()}</Notice>{/if}
	{#each lists as list (list.id)}
		{@const row = listRow(list, now)}
		<CardRow
			title={row.title}
			note={row.note}
			bad={row.error === undefined ? undefined : [m.m_firc_list_failed(), row.error].filter(Boolean).join('. ')}
			onopen={isSaved(list) ? () => (opened = list) : undefined}
		>
			{#snippet lead()}<EntityIcon name={row.icon} />{/snippet}
			{#if !readonly}
				<RowMenu ariaLabel={m.m_firc_list_actions({ name: row.title })}>
					{#snippet menu(close: () => void)}
						<RowMenuItem
							{close}
							disabled={!isSaved(list) || row.busy || sync.busy}
							title={isSaved(list) ? undefined : m.m_firc_list_refresh_unsaved()}
							onclick={() => void refresh(list)}
						>
							{m.m_firc_list_refresh()}
						</RowMenuItem>
						{#if onchange}<RowMenuItem {close} onclick={() => onchange(list)}>{m.common_edit()}</RowMenuItem>{/if}
						<RowMenuItem {close} danger divider onclick={() => onedit({ lists: lists.filter((l) => l !== list) })}>
							{m.common_delete()}
						</RowMenuItem>
					{/snippet}
				</RowMenu>
			{/if}
		</CardRow>
	{:else}
		<p class="kv-muted">{m.m_firc_lists_none()}</p>
	{/each}
</PageCard>

{#if opened}
	<ListRulesDrawer group={id} list={opened} {readonly} onclose={() => (opened = null)} />
{/if}
