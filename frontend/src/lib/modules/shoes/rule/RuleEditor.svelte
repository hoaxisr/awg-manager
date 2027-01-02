<!-- Правило отдельным видом: «Готово» кладёт его в черновик, на роутер оно уйдёт по «Сохранить».
     Правка — своя, до «Готово»: перечитанные настройки её не трогают. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import Columns from '$lib/components/routing/Columns.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Checkbox, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, Nodes, Rule, ShoesState } from '../api';
	import { newRule } from '../model';
	import { ruleContent, whatNote, whatText } from '../ruleWords';
	import { ruleRow } from '../view';
	import OwnSites from './OwnSites.svelte';
	import { RuleDraft } from './ruleDraft.svelte';
	import RuleLists from './RuleLists.svelte';
	import RuleFrame from './RuleFrame.svelte';
	import TargetCard from './TargetCard.svelte';

	interface Props {
		/** `null` — новое. */
		rule: Rule | null;
		model: Model;
		/** Сохранённая модель: состояние — о её адресах. */
		base: Model;
		state: ShoesState | null;
		nodes: Nodes | null;
		tunnels: CoreTunnel[] | null;
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		/** В правиле есть ещё не взятое в черновик. */
		touched?: boolean;
		/** `sets` — отмеченные наборы, которых в модели ещё нет. */
		ondone: (r: Rule, sets: string[]) => void;
		oncancel: () => void;
		ondelete?: () => void;
		/** Окно нового списка или готовых наборов; добавленное сразу отмечается в правиле. */
		onaddlist: (from: 'list' | 'sets', added: (tags: string[]) => void, taken: string[]) => void;
		/** Окно новой группы; созданная сразу выбирается направлением. */
		onnewgroup: (added: (tag: string) => void) => void;
	}

	let {
		rule,
		model,
		base,
		state: s,
		nodes,
		tunnels,
		busy = false,
		touched = $bindable(false),
		ondone,
		oncancel,
		ondelete,
		onaddlist,
		onnewgroup,
	}: Props = $props();

	const draft = new RuleDraft(untrack(() => rule ?? newRule()), () => model);
	$effect(() => {
		touched = draft.touched;
	});

	const row = $derived(ruleRow(draft.next, model, s, nodes, tunnels));
	const ready = $derived(!busy && !draft.bad && !(draft.empty && !draft.quic) && !draft.noTarget);

	/** Чего не хватает «Готово». */
	const why = $derived.by(() => {
		if (draft.bad) return m.m_shoes_rule_fix();
		const what = draft.empty && !draft.quic;
		if (what) return draft.noTarget ? m.m_shoes_rule_need_both() : m.m_shoes_rule_need_what();
		return draft.noTarget ? m.m_shoes_rule_need_where() : '';
	});
</script>

<RuleFrame
	title={rule ? (rule.title ?? whatText(row)) : m.m_shoes_rule_new()}
	description={rule ? (rule.title ? ruleContent(row) : whatNote(row)) : undefined}
	icons={rule ? row.icons : undefined}
	{ready}
	{why}
	ondone={() => ondone(draft.next, draft.newSets)}
	{oncancel}
	extra={ondelete ? remove : undefined}
>
<Columns>
	{#snippet main()}
		<Input label={m.m_shoes_rule_name()} placeholder={m.m_shoes_rule_name_empty()} bind:value={draft.title} fullWidth maxlength={64} />
		<RuleLists {draft} {row} tiles={!rule} {model} {base} state={s} {tunnels} {onaddlist} />
		<OwnSites {draft} />
	{/snippet}
	{#snippet side()}
		<TargetCard
			target={draft.target}
			{model}
			state={s}
			{nodes}
			{tunnels}
			onchange={(t) => (draft.target = t)}
			onnewgroup={() => onnewgroup((group) => (draft.target = { group }))}
		/>
		<PageCard id="rule-more" title={m.m_shoes_rule_more()}>
			<Checkbox label={m.m_shoes_rule_quic()} checked={draft.quic} onchange={(on) => (draft.quic = on)} help={m.m_shoes_rule_quic_desc()} note={draft.quic && draft.empty ? quicAll : undefined} />
			{#if draft.from.sources.length > 0}
				<Notice text={draft.from.sources.join(', ')}>{m.m_shoes_rule_sources()}</Notice>
			{/if}
		</PageCard>
	{/snippet}
</Columns>

</RuleFrame>

{#snippet quicAll()}{m.m_shoes_rule_quic_all()}{/snippet}

{#snippet remove()}
	<Button size="md" variant="outline-danger" disabled={busy} onclick={() => ondelete?.()}>{m.m_shoes_rule_delete()}</Button>
{/snippet}

