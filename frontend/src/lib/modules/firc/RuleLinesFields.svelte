<!-- Вставка сайтов и адресов текстом и «Как поняли»: каждую строку можно поправить до добавления. -->
<script lang="ts">
	import { Button, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import type { Group, Rule } from './groupTypes';
	import RuleDrawer from './RuleDrawer.svelte';
	import { readLines, type RuleLine } from './ruleLines';
	import { ruleNote } from './ruleWords';
	import { kindOf, takesDscp } from './targetChoice';

	interface Props {
		group: Group;
		/** В группе есть обход без сервера. */
		desync?: boolean;
		text?: string;
		/** Что будет добавлено. */
		rules?: Rule[];
	}

	let { group, desync = false, text = $bindable(''), rules = $bindable([]) }: Props = $props();

	/** Вставить можно тысячи строк: на экране — первые. */
	const SHOWN = 100;
	/** Исправленное окном и убранное им; ключ — вставленное. */
	let changed = $state.raw<ReadonlyMap<string, Rule | null>>(new Map());
	let opened = $state.raw<{ line: string; rule: Rule } | null>(null);

	const lines = $derived(
		readLines(text, group).flatMap((x): RuleLine[] => {
			const own = changed.get(x.line);
			if (own === null) return [];
			return [own ? { line: x.line, rule: own } : x];
		}),
	);
	$effect(() => {
		rules = lines.flatMap((x) => x.rule ?? []);
	});

	const note = (x: RuleLine) =>
		x.rule ? (x.siteOnly ? m.m_firc_line_site({ site: x.rule.rule }) : ruleNote(x.rule)) : undefined;

	function set(rule: Rule | null) {
		changed = new Map(changed).set(opened!.line, rule);
		opened = null;
	}
</script>

<Input
	label={m.m_firc_lines_label()}
	value={text}
	rows={6}
	hint={m.m_firc_lines_hint()}
	help={takesDscp(kindOf(group)) ? m.m_firc_lines_help() : undefined}
	spellcheck={false}
	oninput={(v) => (text = v)}
	fullWidth
/>
{#if lines.length}
	<section aria-labelledby="lines-read">
		<h3 id="lines-read">{m.m_firc_lines_read()}</h3>
		{#each lines.slice(0, SHOWN) as x, i (i)}
			<CardRow title={x.line} note={note(x)} bad={x.problem}>
				{#if x.rule}
					<Button variant="link" onclick={() => (opened = { line: x.line, rule: x.rule! })}>{m.common_edit()}</Button>
				{/if}
			</CardRow>
		{/each}
		{#if lines.length > SHOWN}<p class="kv-muted">{m.m_firc_lines_more({ count: lines.length - SHOWN })}</p>{/if}
	</section>
{/if}

{#if opened}
	<RuleDrawer rule={opened.rule} {group} {desync} ondone={set} onclose={() => (opened = null)} ondelete={() => set(null)} />
{/if}

<style>
	section {
		font-size: 14px;
	}

	h3 {
		margin: 0 0 6px;
		font-size: 13px;
		font-weight: 500;
		color: var(--color-text-secondary);
	}
</style>
