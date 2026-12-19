<script lang="ts">
	import { untrack } from 'svelte';
	import { ArrowDown, ArrowUp } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Modal, Button } from '$lib/components/ui';
	import { byId, NAV_SECTIONS } from './navMenu';
	import { defaults, preferences, normalize, reorder } from './navPreferences';
	let { onclose }: { onclose: () => void } = $props();
	const original = untrack(() => JSON.stringify($preferences));
	let draft = $state(untrack(() => normalize($preferences)));
	let resetAll = $state(false);
	const changed = $derived(original !== JSON.stringify($preferences));
	const dirty = () => original !== JSON.stringify(draft);
	function move(group: number, index: number, to: string) {
		const dest = draft.groups.find((g) => g.id === to);
		if (!dest || dest.id === draft.groups[group].id) return;
		dest.items.push(...draft.groups[group].items.splice(index, 1));
	}
	function apply() {
		if (changed) return;
		preferences.set(normalize(draft));
		if (resetAll) navCollapsed.set(false);
		onclose();
	}
	import { navCollapsed } from '$lib/stores/navCollapsed';
</script>

{#snippet arrows(index: number, count: number, name: string, shift: (step: number) => void)}
	{#each [-1, 1] as step}
		<button
			type="button"
			class="arrow"
			disabled={index + step < 0 || index + step >= count}
			aria-label={(step === 1 ? m.nav_lower() : m.nav_higher()) + ' · ' + name}
			onclick={() => shift(step)}
		>
			{#if step === 1}<ArrowDown size={16} />{:else}<ArrowUp size={16} />{/if}
		</button>
	{/each}
{/snippet}
<Modal open title={m.nav_edit_layout()} variant="editor" size="lg" {onclose} hasUnsavedChanges={dirty}>
	<p>{m.nav_edit_hint()}</p>
	{#if draft.favorites.length}
		<h3>{m.nav_fav_title()}</h3>
		{#each draft.favorites as id, j (id)}
			{@const name = byId.get(id)!.label()}
			<div class="entry">
				<span>{name}</span>{@render arrows(j, draft.favorites.length, name, (step) =>
					reorder(draft.favorites, j, step),
				)}
			</div>
		{/each}
	{/if}
	{#each draft.groups as g, i (g.id)}
		{@const section = NAV_SECTIONS.find((s) => s.id === g.id)!}
		<h3>
			<span>{section.label()}</span>{@render arrows(i, draft.groups.length, section.label(), (step) =>
				reorder(draft.groups, i, step),
			)}
		</h3>
		{#each g.items as id, j (id)}
			{@const name = byId.get(id)!.label()}
			<div class="entry">
				<span>{name}</span>
				<select aria-label={name} value={g.id} onchange={(e) => move(i, j, e.currentTarget.value)}>
					{#each NAV_SECTIONS as s}<option value={s.id}>{s.label()}</option>{/each}
				</select>
				{@render arrows(j, g.items.length, name, (step) => reorder(g.items, j, step))}
			</div>
		{/each}
	{/each}
	{#snippet actions()}
		{#if changed}<p role="alert">{m.nav_changed()}</p>{/if}
		<div class="actions">
			<Button variant="primary" disabled={changed} onclick={apply}>{m.nav_save_order()}</Button>
			<Button variant="secondary" onclick={onclose}>{m.common_cancel()}</Button>
			<button type="button" onclick={() => (draft.groups = defaults().groups)}>{m.nav_reset_order()}</button>
			<button
				type="button"
				onclick={() => {
					if (window.confirm(m.nav_reset_confirm())) {
						draft = defaults();
						resetAll = true;
					}
				}}
			>
				{m.nav_reset_all()}
			</button>
		</div>
	{/snippet}
</Modal>

<style>
	h3,
	.entry,
	.actions {
		display: flex;
		align-items: center;
		gap: 6px;
		padding: 5px 0;
	}
	.entry {
		border-bottom: 1px solid var(--color-border);
	}
	.actions {
		flex-wrap: wrap;
		gap: 12px;
	}
	h3 {
		margin-top: 12px;
		font-weight: 500;
		color: var(--color-accent);
		background: var(--color-bg-tertiary);
	}
	span {
		flex: 1;
		overflow-wrap: anywhere;
	}
	select {
		width: 37%;
		padding: 6px;
		border-radius: 4px;
		border: 1px solid var(--color-border);
		background: var(--color-bg-primary);
		color: var(--color-text-primary);
	}
	button {
		color: var(--color-accent);
		cursor: pointer;
	}
	button:disabled {
		opacity: 0.35;
		cursor: default;
	}
	.arrow {
		display: grid;
		place-items: center;
		width: 34px;
		height: 36px;
	}
	.arrow:hover {
		background: var(--color-bg-hover);
	}
	@media (max-width: 640px) {
		.actions {
			display: grid;
			grid-template-columns: repeat(2, minmax(0, 1fr));
			width: 100%;
			gap: 6px 12px;
		}
		.actions :global(button) {
			min-height: 36px;
			white-space: normal;
			overflow-wrap: anywhere;
		}
	}
	@media (max-width: 480px) {
		.entry {
			display: grid;
			grid-template-columns: 1fr 40px 40px;
		}
		.entry span {
			grid-column: 1/-1;
		}
		select {
			width: 100%;
		}
		.arrow {
			height: 42px;
			width: 40px;
		}
	}
</style>
