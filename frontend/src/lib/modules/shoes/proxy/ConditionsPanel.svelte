<!-- «Оставить» и «Убрать» по скачанному составу: страны кнопками, слова полями и серверы галочками (P53). -->
<script lang="ts">
	import { NodeFlag, countryName } from '$lib/components/routing/proxy';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, Checkbox, Input } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import type { Conditions, Preview } from './api';
	import { countryChoice, cycleCountry, dropAll, fits, NODE_LIMIT, takeAll, toggleServer, withWords, wordsText, type CountryChoice } from './conditions';
	import { reasonText, STATES } from './proxyWords';

	interface Props {
		nodes: Preview['nodes'];
		conditions: Conditions;
		/** Узлы прочих источников прокси: предел общий. */
		others: number;
		onchange: (next: Conditions) => void;
	}

	let { nodes, conditions, others, onchange }: Props = $props();

	const CHOICES: Record<CountryChoice, () => string> = {
		none: m.m_shoes_proxy_country_any,
		keep: m.m_shoes_proxy_keep,
		drop: m.m_shoes_proxy_drop,
	};

	let needle = $state('');
	const names = $derived(nodes.map((n) => n.name));
	const countries = $derived.by(() => {
		const count = new Map<string, number>();
		for (const n of nodes) for (const c of n.countries) count.set(c, (count.get(c) ?? 0) + 1);
		return [...count].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
	});
	const taken = $derived(nodes.filter((n) => n.state === 'in').length);
	const total = $derived(taken + others);
	const shown = $derived(nodes.filter((n) => n.name.toLocaleLowerCase().includes(needle.trim().toLocaleLowerCase())));
</script>

<p class="count" class:bad={!fits(taken, others)} role="status">
	{m.m_shoes_proxy_taken({ taken, all: nodes.length })}
	<small>{m.m_shoes_proxy_limit({ total, limit: NODE_LIMIT })}</small>
</p>
{#if total > NODE_LIMIT}<Notice tone="error">{m.m_shoes_proxy_error_too_many({ nodes: total, limit: NODE_LIMIT })}</Notice>{/if}
{#if taken === 0}<Notice tone="error">{m.m_shoes_proxy_error_none_kept()}</Notice>{/if}

{#if countries.length}
	<fieldset>
		<legend>{m.m_shoes_proxy_countries()}</legend>
		<div class="countries">
			{#each countries as [code, count] (code)}
				{@const choice = countryChoice(conditions, code)}
				<button
					type="button"
					class={choice}
					data-country={code}
					title={countryName(code, locale.current)}
					aria-label="{countryName(code, locale.current)}, {count}: {CHOICES[choice]()}"
					onclick={() => onchange(cycleCountry(conditions, code))}
				>
					<NodeFlag {code} size={24} />
					<span>{code} {count}</span>
					{#if choice !== 'none'}<b>{CHOICES[choice]()}</b>{/if}
				</button>
			{/each}
		</div>
		<small class="kv-muted">{m.m_shoes_proxy_countries_hint()}</small>
	</fieldset>
{/if}

<Input
	label={m.m_shoes_proxy_keep_words()}
	value={wordsText(conditions.keep)}
	onchange={(v) => onchange({ ...conditions, keep: withWords(conditions.keep, v) })}
	autocomplete="off"
	fullWidth
/>
<Input
	label={m.m_shoes_proxy_drop_words()}
	hint={m.m_shoes_proxy_words_hint()}
	value={wordsText(conditions.drop)}
	onchange={(v) => onchange({ ...conditions, drop: withWords(conditions.drop, v) })}
	autocomplete="off"
	fullWidth
/>

<fieldset>
	<legend>{m.m_shoes_proxy_servers()}</legend>
	<Input type="search" ariaLabel={m.m_proxy_search()} placeholder={m.m_proxy_search()} value={needle} oninput={(v) => (needle = v)} fullWidth />
	<div class="all">
		<Button variant="link" onclick={() => onchange(takeAll(conditions))}>{m.m_shoes_proxy_take_all()}</Button>
		<Button variant="link" onclick={() => onchange(dropAll(conditions, names))}>{m.m_shoes_proxy_drop_all()}</Button>
	</div>
	<ul>
		{#each shown as node (node.name)}
			{@const off = node.state !== 'in'}
			<li data-server={node.name}>
				<Checkbox
					label={node.name}
					checked={!off}
					onchange={(on) => onchange(toggleServer(conditions, node.name, on, names))}
				>
					{#snippet note()}
						{[off ? STATES[node.state]() : '', node.unsupported ? reasonText(node.unsupported) : ''].filter(Boolean).join(', ')}
					{/snippet}
				</Checkbox>
			</li>
		{:else}
			<li class="kv-muted">{m.common_nothing_found()}</li>
		{/each}
	</ul>
</fieldset>

<style>
	.count {
		margin: 0;
		font-weight: 500;
	}

	.count.bad {
		color: var(--color-error);
	}

	.count small {
		display: block;
		font-size: 13px;
		font-weight: 400;
		color: var(--color-text-muted);
	}

	fieldset {
		display: flex;
		flex-direction: column;
		gap: 8px;
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}

	legend {
		margin-bottom: 6px;
		padding: 0;
		font-weight: 500;
	}

	.countries {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}

	button {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		min-height: 36px;
		padding: 4px 10px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-secondary);
		color: var(--color-text-primary);
		font: inherit;
		font-size: 14px;
		cursor: pointer;
	}

	button.keep {
		border-color: var(--color-success);
	}

	button.drop {
		border-color: var(--color-error);
		text-decoration: line-through;
	}

	button b {
		font-size: 12px;
		font-weight: 500;
	}

	button.keep b {
		color: var(--color-success);
	}

	button.drop b {
		color: var(--color-error);
	}

	button:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.all {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 14px;
	}

	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		border-top: 1px solid var(--color-border);
		overflow-wrap: anywhere;
	}
</style>
