<script lang="ts">
	import { X } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { countryFlag } from './warpscoutUi';

	interface Props {
		values: string[];
		onchange: (next: string[]) => void;
		/** Длина кода: 3 — IATA колокейшна, 2 — ISO страны. */
		codeLength: 2 | 3;
		label?: string;
		quick?: string[];
		placeholder?: string;
		emptyLabel?: string;
		showFlags?: boolean;
		disabled?: boolean;
		ariaLabel?: string;
	}

	let {
		values,
		onchange,
		codeLength,
		label = '',
		quick = [],
		placeholder = '',
		emptyLabel = '',
		showFlags = false,
		disabled = false,
		ariaLabel,
	}: Props = $props();

	let draft = $state('');
	let invalid = $state(false);

	const pattern = $derived(codeLength === 2 ? /^[A-Z]{2}$/ : /^[A-Z0-9]{3}$/);
	const availableQuick = $derived(quick.filter((q) => !values.includes(q)));

	function add(raw: string): void {
		const parts = raw
			.toUpperCase()
			.split(/[\s,;]+/)
			.map((s) => s.trim())
			.filter(Boolean);
		if (parts.length === 0) return;
		const bad = parts.filter((p) => !pattern.test(p));
		const next = [...values];
		for (const p of parts) {
			if (pattern.test(p) && !next.includes(p)) next.push(p);
		}
		invalid = bad.length > 0;
		draft = bad.join(' ');
		if (next.length !== values.length) onchange(next);
	}

	function remove(code: string): void {
		onchange(values.filter((v) => v !== code));
	}

	function onKey(e: KeyboardEvent): void {
		if (e.key === 'Enter' || e.key === ',' || e.key === ' ') {
			e.preventDefault();
			add(draft);
		} else if (e.key === 'Backspace' && draft === '' && values.length > 0) {
			remove(values[values.length - 1]);
		} else {
			invalid = false;
		}
	}
</script>

<div class="chip-editor" class:disabled>
	{#if availableQuick.length > 0 && !disabled}
		<div class="head-row">
			<div class="quick">
				{#each availableQuick as q (q)}
					<button
						type="button"
						class="quick-btn mono"
						onclick={() => add(q)}
					>+{q}</button>
				{/each}
			</div>
		</div>
	{/if}
	<!-- Подпись лежит на верхней рамке, как у ui/Input. -->
	<div class="chips-frame">
		{#if label}<span class="frame-label" title={label}>{label}</span>{/if}
		<div class="chips" class:invalid role="group" aria-label={ariaLabel || label}>
			{#each values as code (code)}
				<span class="code-chip">
					{#if showFlags && countryFlag(code)}<span class="flag">{countryFlag(code)}</span>{/if}
					<span class="mono">{code}</span>
					{#if !disabled}
						<button
							type="button"
							class="chip-x"
							aria-label={m.warpscout_chip_remove({ code })}
							onclick={() => remove(code)}
						>
							<X size={11} />
						</button>
					{/if}
				</span>
			{/each}
			{#if values.length === 0 && emptyLabel}
				<span class="empty">{emptyLabel}</span>
			{/if}
			<input
				class="chip-input mono"
				type="text"
				bind:value={draft}
				{placeholder}
				{disabled}
				maxlength={64}
				onkeydown={onKey}
				onblur={() => add(draft)}
				aria-label={ariaLabel || label
					? m.warpscout_chip_add_in({ group: ariaLabel || label })
					: m.warpscout_chip_add()}
			/>
		</div>
	</div>
</div>

<style>
	.chip-editor {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		min-width: 0;
	}
	.chip-editor.disabled {
		opacity: 0.6;
	}
	.head-row {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 0.2rem 0.4rem;
		flex-wrap: wrap;
		min-height: 1.125rem;
	}
	.chips-frame {
		position: relative;
		padding-top: 6px;
	}
	.frame-label {
		position: absolute;
		top: 6px;
		left: 10px;
		z-index: 1;
		transform: translateY(-50%);
		max-width: calc(100% - 20px);
		padding: 0 2px;
		/* Как у ui/Input: над рамкой видна поверхность, ниже — фон поля. */
		background: linear-gradient(transparent 50%, var(--ndwu-color-gray-0) 50%);
		color: var(--ndwu-color-gray-50);
		font-size: 11px;
		line-height: 1;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		pointer-events: none;
	}
	.chips {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem;
		padding: 0.25rem 0.6rem;
		min-height: 40px;
		box-sizing: border-box;
		/* Рамка как у полей роутера (ui/Input, ui/Dropdown). */
		background: var(--ndwu-color-gray-0);
		border: 1px solid var(--ndwu-color-gray-20);
		border-radius: 3px;
	}
	.chips:focus-within {
		border-color: var(--ndwu-color-brand-50);
	}
	.chips.invalid {
		border-color: var(--ndwu-color-red-40);
	}
	.code-chip {
		display: inline-flex;
		align-items: center;
		gap: 0.2rem;
		padding: 0.05rem 0.3rem 0.05rem 0.4rem;
		font-size: 0.72rem;
		line-height: 1.3;
		background: var(--color-accent-tint);
		border: 1px solid var(--color-accent-border);
		border-radius: 999px;
		color: var(--color-text-primary);
	}
	.chip-x {
		display: inline-flex;
		align-items: center;
		border: 0;
		background: transparent;
		color: var(--color-text-muted);
		cursor: pointer;
		padding: 0;
	}
	.chip-x:hover {
		color: var(--color-error);
	}
	.empty {
		font-size: 0.73rem;
		color: var(--color-text-muted);
	}
	.chip-input {
		flex: 1 1 3.5rem;
		min-width: 3.5rem;
		border: 0;
		outline: none;
		background: transparent;
		color: var(--color-text-primary);
		font-size: 0.78rem;
		text-transform: uppercase;
		padding: 0.05rem 0.15rem;
		line-height: 1.25;
	}
	.chip-input::placeholder {
		font-family: var(--font-sans);
		text-transform: none;
		color: var(--ndwu-color-gray-40);
	}
	.chip-input:focus {
		box-shadow: none;
	}
	.quick {
		display: inline-flex;
		flex-wrap: nowrap;
		flex-shrink: 0;
		gap: 0.15rem;
	}
	.quick-btn {
		font-size: 0.68rem;
		line-height: 1.2;
		padding: 0.08rem 0.36rem;
		border: 1px solid var(--color-border);
		border-radius: 999px;
		background: var(--color-bg-tertiary);
		color: var(--color-text-secondary);
		cursor: pointer;
		white-space: nowrap;
		transition: color 0.12s ease, border-color 0.12s ease;
	}
	.quick-btn:hover:not(:disabled) {
		color: var(--color-accent);
		border-color: var(--color-accent);
	}
	.mono {
		font-family: var(--font-mono);
	}
	.flag {
		font-size: 0.8rem;
	}
</style>
