<!-- Свои сайты и адреса: метками через одно поле или одним текстом. -->
<script lang="ts">
	import { tick } from 'svelte';
	import { X } from 'lucide-svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { fieldErrors } from '../words';
	import type { RuleDraft } from './ruleDraft.svelte';

	let { draft }: { draft: RuleDraft } = $props();

	/** Столько меток показывается сразу. */
	const SHOWN = 100;
	let shown = $state(SHOWN);
	/** Поля, из которых уже ушли: в недописанной строке ошибку не ищем. */
	let left = $state({ entry: false, bulk: false, exact: false });

	const labels = $derived([
		...draft.sites.map((value) => ({ value, list: 'sites' as const })),
		...draft.exact.map((value) => ({ value, list: 'exact' as const })),
		...draft.nets.map((value) => ({ value, list: 'nets' as const })),
	]);

	let root = $state<HTMLDivElement>();
	const field = () => root?.querySelector<HTMLInputElement>('form input');

	function add(text?: string) {
		const before = new Set(labels.map((x) => x.list + x.value));
		draft.add(text);
		left.entry = true;
		// Добавленное должно быть видно.
		const last = labels.findLastIndex((x) => !before.has(x.list + x.value));
		shown = Math.max(shown, last + 1);
	}

	function paste(e: ClipboardEvent) {
		const text = e.clipboardData?.getData('text') ?? '';
		// Поле в одну строку переносы теряет, а с ними и комментарии: разбираем сами.
		if (!text.includes('\n')) return;
		e.preventDefault();
		add([draft.entry, text].filter(Boolean).join('\n'));
	}

	/** Метки с фокусом больше нет: он — на следующей, а после последней — в поле. */
	async function remove(i: number) {
		const { value, list } = labels[i];
		draft[list] = draft[list].filter((x) => x !== value);
		await tick();
		const crosses = root?.querySelectorAll<HTMLElement>('.site button') ?? [];
		(crosses[i] ?? field())?.focus();
	}

	const entryError = (e: { text: string }) => m.m_shoes_entry_bad({ text: e.text });
</script>

<div bind:this={root}>
	<PageCard id="rule-sites" title={m.m_shoes_rule_own()}>
		{#snippet actions()}
			{#if draft.bulk !== null}
				<Button variant="link" onclick={() => draft.toLabels()}>{m.m_shoes_rule_by_labels()}</Button>
			{:else if labels.length > 0}
				<Button variant="link" onclick={() => draft.toText()}>{m.m_shoes_rule_by_text()}</Button>
			{/if}
		{/snippet}

		{#if draft.bulk === null}
			<form
				class="add"
				novalidate
				onsubmit={(e) => {
					e.preventDefault();
					add();
				}}
				onpaste={paste}
			>
				<Input
					ariaLabel={m.m_shoes_rule_entry()}
					placeholder={m.m_shoes_rule_entry()}
					hint={m.m_shoes_rule_entry_hint()}
					error={left.entry ? fieldErrors(draft.result.errors, entryError) : undefined}
					spellcheck={false}
					autocomplete="off"
					value={draft.entry}
					oninput={(v) => (draft.entry = v)}
					onblur={() => (left.entry = true)}
					fullWidth
				/>
				<Button size="md" type="submit">{m.common_add()}</Button>
			</form>
			{#if labels.length > 0}
				<ul>
					{#each labels.slice(0, shown) as { value, list }, i (list + value)}
						<li class="site">
							<span>{value}</span>
							{#if list === 'exact'}<small>{m.m_shoes_rule_exact_mark()}</small>{/if}
							<button type="button" aria-label={m.m_shoes_rule_remove({ value })} onclick={() => void remove(i)}><X size={14} /></button>
						</li>
					{/each}
				</ul>
			{/if}
			{#if labels.length > shown}
				<Button variant="link" onclick={() => (shown += SHOWN)}>{m.m_shoes_more()}</Button>
			{/if}
		{:else}
			<div class="text">
				<Input
					rows={8}
					ariaLabel={m.m_shoes_rule_bulk()}
					hint={m.m_shoes_rule_bulk_hint()}
					error={left.bulk ? fieldErrors(draft.result.errors, (e) => m.m_shoes_line_not_entry(e)) : undefined}
					spellcheck={false}
					value={draft.bulk}
					oninput={(v) => (draft.bulk = v)}
					onblur={() => (left.bulk = true)}
					fullWidth
				/>
				{#if draft.from.domains.length > 0}
					<Input
						rows={2}
						label={m.m_shoes_rule_exact()}
						error={left.exact ? fieldErrors(draft.result.exactErrors, (e) => m.m_shoes_line_not_site(e)) : undefined}
						spellcheck={false}
						value={draft.exactText}
						oninput={(v) => (draft.exactText = v)}
						onblur={() => (left.exact = true)}
						fullWidth
					/>
				{/if}
			</div>
		{/if}
	</PageCard>
</div>

<style>
	.add {
		display: flex;
		align-items: flex-start;
		gap: 8px;
	}

	.add > :global(:first-child) {
		flex: 1;
		min-width: 0;
	}

	.add :global(.btn) {
		flex: none;
	}

	ul {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
		margin: 14px 0 0;
		padding: 0;
		list-style: none;
	}

	.site {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
		max-width: 100%;
		min-height: 32px;
		padding: 0 2px 0 11px;
		border-radius: var(--radius-sm);
		background: var(--color-accent-tint);
		font-size: 14px;
		overflow-wrap: anywhere;
	}

	.site span {
		min-width: 0;
	}

	small {
		font-size: 12.5px;
		color: var(--color-text-muted);
	}

	.site button {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-text-muted);
		cursor: pointer;
	}

	.site button:focus-visible {
		outline: 2px solid var(--color-accent);
	}

	.text {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
</style>
