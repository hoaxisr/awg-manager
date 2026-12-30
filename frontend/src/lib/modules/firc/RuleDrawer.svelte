<!-- Правка своего правила: что это, чем отвечать и каким способом обходить. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { errorView } from './errors';
	import { same } from './groupEdit';
	import { listStrategies } from './groupsApi';
	import type { Group, Rule, RuleType } from './groupTypes';
	import { isComment, readAnswer, readPorts, readRule } from './ruleInput';
	import { isSubnet, TYPE_WORDS } from './ruleWords';
	import { AUTO, wayOptions, withWay, type Proto } from './strategyWords';
	import { kindOf, takesDscp } from './targetChoice';

	interface Props {
		rule: Rule;
		group: Group;
		/** В группе есть обход без сервера: способ можно закрепить. */
		desync: boolean;
		ondone: (rule: Rule) => void;
		onclose: () => void;
		ondelete: () => void;
	}

	let { rule, group, desync, ondone, onclose, ondelete }: Props = $props();

	const start = untrack(() => rule);
	let type = $state<RuleType>(start.type);
	let text = $state(start.rule);
	let proto = $state<'' | 'tcp' | 'udp'>(start.proto ?? '');
	let ports = $state(start.ports ?? '');
	let answer = $state(start.answer ?? '');
	let comment = $state(start.comment ?? '');
	let strategy = $state.raw(start.strategy);

	const kind = $derived(kindOf(group));
	const subnet = $derived(isSubnet(type));
	const dscp = $derived(type === 'dscp');
	/** Только у имени бывают ответ и способ обхода. */
	const named = $derived(!subnet && !dscp);
	const types = $derived(
		(Object.keys(TYPE_WORDS) as RuleType[])
			.filter((t) => t !== 'dscp' || takesDscp(kind) || start.type === t)
			.map((value) => ({ value, label: TYPE_WORDS[value]() })),
	);
	/** Лишнее показано, пока его не уберут: `fircd` с ним откажет. */
	const answers = $derived(named && (kind === 'hosts' || kind === 'tunnels' || start.answer));
	const ways = $derived(named && (desync || start.strategy));

	const read = $derived(readRule(type, text));
	const readyPorts = $derived(subnet && proto ? readPorts(ports) : '');
	const readyAnswer = $derived(!answers || answer.trim() === '' ? '' : readAnswer(answer, kind === 'hosts'));
	const answerMissing = $derived(kind === 'hosts' && named && answer.trim() === '');
	const ready = $derived(read !== null && readyPorts !== null && readyAnswer !== null && !answerMissing && isComment(comment));

	const next = $derived<Rule>({
		...start,
		type,
		rule: read ?? text,
		comment: comment.trim() || undefined,
		proto: subnet && proto ? proto : undefined,
		ports: (subnet && readyPorts) || undefined,
		answer: readyAnswer || undefined,
		strategy: named ? strategy : undefined,
	});
	const touched = $derived(!same('rules', [next], [start]));

	/** Выражение проверит `fircd`. */
	const BAD: Partial<Record<RuleType, () => string>> = {
		namespace: m.m_firc_rule_bad_site,
		domain: m.m_firc_rule_bad_site,
		wildcard: m.m_firc_rule_bad_mask,
		subnet: m.m_firc_rule_bad_subnet,
		subnet6: m.m_firc_rule_bad_subnet6,
		dscp: m.m_firc_rule_bad_dscp,
	};
	const PROTOS: [Proto, () => string][] = [
		['tcp', m.m_firc_rule_way],
		['quic', m.m_firc_rule_way_q],
	];

	const strategies = new Loaded(listStrategies);
	onMount(() => {
		if (desync || start.strategy) void strategies.reload();
	});
</script>

<EditDrawer title={m.m_firc_rule_title()} {ready} {touched} ondone={() => ondone(next)} {onclose} {ondelete}>
	<Dropdown
		label={m.m_firc_rule_type()}
		value={type}
		options={types}
		onchange={(v) => (type = v)}
		fullWidth
	/>
	<Input
		label={dscp ? m.m_firc_rule_dscp() : m.m_firc_rule_value()}
		help={dscp ? m.m_firc_rule_dscp_help() : undefined}
		inputmode={dscp ? 'numeric' : undefined}
		value={text}
		error={read === null && text.trim() !== '' ? BAD[type]?.() : undefined}
		spellcheck={false}
		oninput={(v) => (text = v)}
		fullWidth
	/>
	{#if subnet}
		<Dropdown
			label={m.m_firc_rule_proto()}
			value={proto}
			options={[
				{ value: '', label: m.m_firc_rule_proto_any() },
				{ value: 'tcp', label: 'TCP' },
				{ value: 'udp', label: 'UDP' },
			]}
			onchange={(v) => (proto = v)}
			fullWidth
		/>
		{#if proto}
			<Input
				label={m.m_firc_rule_ports()}
				value={ports}
				hint={m.m_firc_rule_ports_hint()}
				error={readyPorts === null ? m.m_firc_rule_ports_bad() : undefined}
				oninput={(v) => (ports = v)}
				fullWidth
			/>
		{/if}
	{/if}
	{#if answers}
		<Input
			label={m.m_firc_rule_answer_field()}
			value={answer}
			hint={kind === 'hosts' ? m.m_firc_rule_answer_hint() : m.m_firc_rule_answer_optional()}
			error={readyAnswer === null ? m.m_firc_rule_answer_bad() : undefined}
			spellcheck={false}
			oninput={(v) => (answer = v)}
			fullWidth
		/>
	{/if}
	{#if ways}
		{#if strategies.error}
			<Notice tone="error" details={errorView(strategies.error)?.details}>{m.m_firc_ways_failed()}</Notice>
		{/if}
		{#each PROTOS as [p, label] (p)}
			<Dropdown
				label={label()}
				value={strategy?.[p] ?? AUTO}
				options={wayOptions(strategies.data, p, strategy?.[p])}
				onchange={(id) => (strategy = withWay(strategy, p, id))}
				fullWidth
			/>
		{/each}
	{/if}
	<Input
		label={m.m_firc_rule_comment()}
		value={comment}
		error={isComment(comment) ? undefined : m.m_firc_rule_comment_bad()}
		oninput={(v) => (comment = v)}
		fullWidth
	/>
</EditDrawer>
