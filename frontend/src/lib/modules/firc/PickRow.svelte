<!-- Способ, который можно взять: галочка, имя под него и что он делает. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Checkbox, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { isName } from './strategyInput';

	interface Props {
		/** Как назван в окне: для галочки и поля имени. */
		label: string;
		checked: boolean;
		/** Без неё брать нечего. */
		disabled?: boolean;
		/** `undefined` — имени не дают. */
		name?: string;
		words: string;
		meta?: string;
		oncheck: (on: boolean) => void;
		onname: (name: string) => void;
		children?: Snippet;
	}

	let { label, checked, disabled = false, name, words, meta, oncheck, onname, children }: Props = $props();
</script>

<div class="row">
	<Checkbox {checked} {disabled} {label} hideLabel onchange={oncheck} />
	<div class="text">
		{#if name === undefined}
			<span>{label}</span>
		{:else}
			<Input
				ariaLabel={m.m_firc_pick_name({ label })}
				value={name}
				oninput={onname}
				error={isName(name) ? undefined : m.m_firc_pick_name_bad()}
				spellcheck={false}
				fullWidth
			/>
		{/if}
		<small>{words}</small>
		{@render children?.()}
	</div>
	{#if meta}<span class="meta">{meta}</span>{/if}
</div>

<style>
	.row {
		display: flex;
		align-items: flex-start;
		gap: 12px;
		padding: 10px 0;
		border-top: 1px solid var(--color-border);
	}

	.text {
		display: flex;
		flex-direction: column;
		flex: 1;
		gap: 4px;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	small,
	.meta {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.meta {
		text-align: right;
		white-space: nowrap;
	}
</style>
