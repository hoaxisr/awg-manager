<!-- Что внутри готового списка: поиск, выключатель и вид каждого правила. Пишется сразу. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadingSpinner } from '$lib/components/layout';
	import { Button, Dropdown, FieldRow, Input, SideDrawer, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { latest } from '$lib/utils/latest';
	import { Request } from '$lib/utils/request.svelte';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { errorView } from './errors';
	import { listRules, patchListRule } from './groupsApi';
	import type { GroupList, ListRule, ListRulesPage, RuleType } from './groupTypes';
	import { listTitle } from './listRows';
	import { TYPE_WORDS, typeWord } from './ruleWords';

	interface Props {
		group: string;
		list: GroupList;
		readonly: boolean;
		onclose: () => void;
	}

	let { group, list, readonly, onclose }: Props = $props();

	const PAGE = 100;
	/** Вид меняют только у имён: у адресов и масок он другим не бывает. */
	const SITES: RuleType[] = ['namespace', 'domain'];

	let search = $state('');
	/** По чему найдено показанное. */
	let asked = '';
	let rules = $state.raw<ListRule[]>([]);
	let matched = $state<number | null>(null);
	let error = $state.raw<unknown>(null);
	const change = new Request();
	const refusal = $derived(change.error === null ? null : errorView(change.error));

	const read = latest<ListRulesPage & { offset: number }>(
		async () => {
			const offset = rules.length;
			return { ...(await listRules(group, list.id, asked, offset, PAGE)), offset };
		},
		(page) => {
			rules = [...rules.slice(0, page.offset), ...page.rules];
			matched = page.matched;
			error = null;
		},
		(e) => (error = e),
	);
	onMount(() => void read());

	function find(e: SubmitEvent) {
		e.preventDefault();
		asked = search.trim();
		rules = [];
		matched = null;
		void read();
	}

	const set = (rule: ListRule, over: Partial<Pick<ListRule, 'type' | 'enable'>>) =>
		change.run(async () => {
			await patchListRule(group, list.id, { id: rule.id, ...over });
			rules = rules.map((r) => (r.id === rule.id ? { ...r, ...over } : r));
		});
</script>

<SideDrawer open title={listTitle(list.url)} onClose={onclose}>
	<div class="search">
		<FieldRow onsubmit={find}>
			<Input type="search" ariaLabel={m.m_firc_list_search()} placeholder={m.m_firc_list_search()} bind:value={search} fullWidth />
			<Button size="md" type="submit">{m.m_firc_list_find()}</Button>
		</FieldRow>
	</div>
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
	{#if error}<Notice tone="error" details={errorView(error)?.details}>{m.m_firc_list_rules_failed()}</Notice>{/if}
	{#if matched === null}
		{#if !error}<LoadingSpinner />{/if}
	{:else}
		<p class="kv-muted" role="status">{matched ? m.m_firc_list_matched({ count: matched }) : m.common_nothing_found()}</p>
	{/if}
	{#each rules as rule (rule.id)}
		<CardRow title={rule.rule} note={SITES.includes(rule.type) && !readonly ? undefined : typeWord(rule.type)} off={!rule.enable}>
			{#if SITES.includes(rule.type) && !readonly}
				<Dropdown
					plain
					value={rule.type}
					options={SITES.map((value) => ({ value, label: TYPE_WORDS[value]() }))}
					ariaLabel={rule.rule}
					disabled={change.busy}
					onchange={(type) => void set(rule, { type })}
				/>
			{/if}
			<Toggle
				size="sm"
				spinner="overlay"
				controlled
				checked={rule.enable}
				disabled={readonly || change.busy}
				ariaLabel={m.m_firc_rule_toggle({ rule: rule.rule })}
				onchange={(enable) => void set(rule, { enable })}
			/>
		</CardRow>
	{/each}
	{#if matched !== null && rules.length < matched}
		<div class="kv-actions"><Button size="md" onclick={() => void read()}>{m.common_show_more()}</Button></div>
	{/if}
</SideDrawer>

<style>
	.search {
		margin-bottom: 12px;
	}
</style>
