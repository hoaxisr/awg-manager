<!-- Правило отдельным видом: «Готово» кладёт его в черновик, на роутер оно уйдёт по «Сохранить».
     Правка — своя, до «Готово»: перечитанные настройки её не трогают. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { PageHeader } from '$lib/components/layout';
	import IconStack from '$lib/components/routing/IconStack.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { BackLink, Button, Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, Nodes, Rule, ShoesState } from '../api';
	import { newRule, proxyOf } from '../model';
	import { whatNote, whatText } from '../ruleWords';
	import { ruleRow } from '../view';
	import OwnSites from './OwnSites.svelte';
	import { RuleDraft } from './ruleDraft.svelte';
	import RuleLists from './RuleLists.svelte';
	import TargetPicker from './TargetPicker.svelte';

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
		onaddlist: (from: 'list' | 'sets', added: (tags: string[]) => void) => void;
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

<div class="back" data-sveltekit-noscroll><BackLink href="/engine/shoes" label={m.nav_item_engine()} /></div>
{#if rule}
	<PageHeader title={whatText(row)} description={whatNote(row)} autofocus>
		{#snippet lead()}<IconStack names={row.icons} />{/snippet}
	</PageHeader>
{:else}
	<PageHeader title={m.m_shoes_rule_new()} autofocus />
{/if}

<div class="cols">
	<div class="col">
		<RuleLists {draft} tiles={!rule} {model} {base} state={s} {tunnels} {onaddlist} />
		<OwnSites {draft} />
	</div>
	<div class="col">
		<PageCard id="rule-target" title={m.m_shoes_rule_where()}>
			<TargetPicker
				labelledby="card-rule-target"
				target={draft.target}
				{model}
				state={s}
				{nodes}
				{tunnels}
				onchange={(t) => (draft.target = t)}
			/>
			{#if tunnels?.every((t) => proxyOf(t.id) !== null)}
				<div class="kv-links"><a href="/tunnels">{m.m_shoes_tunnel_create()}</a></div>
			{/if}
		</PageCard>
		<PageCard id="rule-more" title={m.m_shoes_rule_more()}>
			<Checkbox label={m.m_shoes_rule_quic()} checked={draft.quic} onchange={(on) => (draft.quic = on)} note={quicNote} />
			{#if draft.from.sources.length > 0}
				<Notice text={draft.from.sources.join(', ')}>{m.m_shoes_rule_sources()}</Notice>
			{/if}
		</PageCard>
	</div>
</div>

{#snippet quicNote()}{draft.quic && draft.empty ? m.m_shoes_rule_quic_all() : m.m_shoes_rule_quic_desc()}{/snippet}

<div class="kv-actions foot">
	<Button size="md" variant="primary" disabled={!ready} onclick={() => ondone(draft.next, draft.newSets)}>{m.common_done()}</Button>
	<Button size="md" onclick={oncancel}>{m.common_cancel()}</Button>
	{#if why}<span class="why" role="status">{why}</span>{/if}
	{#if ondelete}
		<span class="delete">
			<Button size="md" variant="outline-danger" disabled={busy} onclick={ondelete}>{m.m_shoes_rule_delete()}</Button>
		</span>
	{/if}
</div>

<style>
	.back {
		margin: 0 0 6px -10px;
	}

	.cols {
		display: grid;
		grid-template-columns: minmax(0, 1.75fr) minmax(280px, 1fr);
		align-items: start;
		gap: 12px;
	}

	.col {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 12px;
		min-width: 0;
	}

	@media (max-width: 760px) {
		.cols {
			grid-template-columns: minmax(0, 1fr);
		}
	}

	.foot {
		margin-top: 18px;
	}

	.why {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.delete {
		margin-left: auto;
	}
</style>
