<script lang="ts">
	// Правило отдельным видом: «Готово» кладёт его в черновик, на роутер оно уйдёт по «Сохранить».
	// Правка — своя, до «Готово»: перечитанные настройки её не трогают.
	import { untrack } from 'svelte';
	import { PageHeader } from '$lib/components/layout';
	import { BackLink, Button, Checkbox, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, Rule, ShoesState } from './api';
	import { edited, emptyRule, newRule, noTarget, parseNets, parseSites, type Parsed } from './model';
	import Notice from './Notice.svelte';
	import TargetSelect from './TargetSelect.svelte';
	import { titleOf } from './view';

	interface Props {
		/** `null` — новое. */
		rule: Rule | null;
		model: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		/** В полях есть ещё не взятое в черновик. */
		touched?: boolean;
		ondone: (r: Rule) => void;
		oncancel: () => void;
		ondelete?: () => void;
		/** Новые списки сразу отмечаются в правиле. */
		onaddlist: (added: (tags: string[]) => void) => void;
	}

	let {
		rule,
		model,
		state: s,
		tunnels,
		busy = false,
		touched = $bindable(false),
		ondone,
		oncancel,
		ondelete,
		onaddlist,
	}: Props = $props();

	/** Столько ошибок поля называем сами, остальные — числом. */
	const SHOWN = 3;

	const from = untrack(() => rule ?? newRule());
	let sites = $state(from.domainSuffixes.join('\n'));
	let exact = $state(from.domains.join('\n'));
	let nets = $state(from.ipCidrs.join('\n'));
	let ruleSets = $state.raw(from.ruleSets);
	let target = $state.raw(from.target);
	let quic = $state(from.quic);
	/** Поля, из которых уже ушли: в недописанной строке ошибку не ищем. */
	let left = $state({ sites: false, exact: false, nets: false });

	const parsed = $derived({
		sites: edited(sites, from.domainSuffixes, parseSites),
		exact: edited(exact, from.domains, parseSites),
		nets: edited(nets, from.ipCidrs, parseNets),
	});
	const next = $derived<Rule>({
		...from,
		domainSuffixes: parsed.sites.values,
		domains: parsed.exact.values,
		ipCidrs: parsed.nets.values,
		ruleSets,
		quic,
		target,
	});
	const bad = $derived([parsed.sites, parsed.exact, parsed.nets].some((p) => p.errors.length > 0));
	const empty = $derived(emptyRule(next));
	// Весь QUIC — тоже правило, пустое без него — нет.
	const ready = $derived(!busy && !bad && !(empty && !quic) && !noTarget(target));

	const typed = $derived(
		sites !== from.domainSuffixes.join('\n') ||
			exact !== from.domains.join('\n') ||
			nets !== from.ipCidrs.join('\n') ||
			ruleSets.join() !== from.ruleSets.join() ||
			target !== from.target ||
			quic !== from.quic,
	);
	$effect(() => {
		touched = typed;
	});

	function errorOf(p: Parsed, show: boolean, line: (e: Parsed['errors'][number]) => string): string | undefined {
		if (!show || p.errors.length === 0) return undefined;
		const more = p.errors.length - SHOWN;
		return p.errors.slice(0, SHOWN).map(line).join('; ') + (more > 0 ? ` ${m.m_shoes_and_more({ count: more })}` : '');
	}
	const siteError = (e: Parsed['errors'][number]) => m.m_shoes_line_not_site(e);
	const netError = (e: Parsed['errors'][number]) => m.m_shoes_line_not_net(e);

	const addLists = (tags: string[]) => (ruleSets = [...new Set([...ruleSets, ...tags])]);

	function toggleList(tag: string, on: boolean) {
		ruleSets = on ? [...ruleSets, tag] : ruleSets.filter((x) => x !== tag);
	}
</script>

<div class="back"><BackLink href="/engine/shoes" label={m.nav_item_engine()} /></div>
<PageHeader title={m.m_shoes_rule_title()} description={m.m_shoes_rule_desc()} autofocus />

<section class="kv-section">
	<h2 class="kv-title">{m.m_shoes_col_what()}</h2>
	<div class="fields">
		<Input
			rows={4}
			label={m.m_shoes_rule_sites()}
			hint={m.m_shoes_rule_sites_hint()}
			error={errorOf(parsed.sites, left.sites, siteError)}
			spellcheck={false}
			value={sites}
			oninput={(v) => (sites = v)}
			onblur={() => (left.sites = true)}
			fullWidth
		/>
		{#if from.domains.length > 0}
			<Input
				rows={2}
				label={m.m_shoes_rule_exact()}
				error={errorOf(parsed.exact, left.exact, siteError)}
				spellcheck={false}
				value={exact}
				oninput={(v) => (exact = v)}
				onblur={() => (left.exact = true)}
				fullWidth
			/>
		{/if}
		<Input
			rows={2}
			label={m.m_shoes_rule_nets()}
			placeholder="203.0.113.0/24"
			error={errorOf(parsed.nets, left.nets, netError)}
			spellcheck={false}
			value={nets}
			oninput={(v) => (nets = v)}
			onblur={() => (left.nets = true)}
			fullWidth
		/>
		{#if from.sources.length > 0}
			<Notice text={from.sources.join(', ')}>{m.m_shoes_rule_sources()}</Notice>
		{/if}
	</div>
	<h3 class="lists-title">{m.m_shoes_lists_title()}</h3>
	{#each model.ruleSets as set (set.tag)}
		<Checkbox label={titleOf(set)} checked={ruleSets.includes(set.tag)} onchange={(on) => toggleList(set.tag, on)} />
	{/each}
	<div class="kv-links">
		<button type="button" class="kv-link" onclick={() => onaddlist(addLists)}>{m.m_shoes_list_add()}</button>
	</div>
</section>

<section class="kv-section">
	<h2 class="kv-title">{m.m_shoes_col_where()}</h2>
	<div class="fields target">
		<TargetSelect label={m.m_shoes_rule_target()} {target} {model} state={s} {tunnels} onchange={(t) => (target = t)} />
	</div>
	{#if tunnels?.length === 0}
		<div class="kv-links"><a href="/tunnels">{m.m_shoes_tunnel_create()}</a></div>
	{/if}
	<div class="quic">
		<Checkbox label={m.m_shoes_rule_quic()} checked={quic} onchange={(on) => (quic = on)} note={quic && empty ? allQuic : undefined} />
	</div>
</section>

{#snippet allQuic()}{m.m_shoes_rule_quic_all()}{/snippet}

<div class="kv-actions">
	<Button size="md" variant="primary" disabled={!ready} onclick={() => ondone(next)}>{m.common_done()}</Button>
	<Button size="md" onclick={oncancel}>{m.common_cancel()}</Button>
	{#if ondelete}
		<span class="delete"><Button size="md" variant="outline-danger" disabled={busy} onclick={ondelete}>{m.common_delete()}</Button></span>
	{/if}
</div>

<style>
	.back {
		margin: 0 0 6px -10px;
	}

	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
		max-width: 480px;
		margin-top: 10px;
	}

	.target {
		max-width: 350px;
	}

	.lists-title {
		margin: 20px 0 4px;
		font-size: 15px;
		font-weight: 500;
	}

	.quic {
		margin-top: 10px;
	}

	.delete {
		margin-left: auto;
	}
</style>
