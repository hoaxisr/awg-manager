<script lang="ts" generics="T extends string">
	import { m } from '$lib/i18n';
	import FieldHint from './FieldHint.svelte';

	interface Props {
		label: string;
		/** Пояснение за значком «?» после подписи (как в интерфейсе роутера). */
		help?: string;
		/** Имя группы радиокнопок: уникально на странице. */
		name: string;
		value: T;
		/** help — пояснение варианта за своим «?» после подписи варианта. */
		options: { value: T; label: string; help?: string; disabled?: boolean }[];
		disabled?: boolean;
		/**
		 * Как у Toggle: выбор не применяется сам — отметка остаётся на `value`,
		 * пока родитель его не сменит (нужно, когда onchange сохраняет и может
		 * не сохранить).
		 */
		controlled?: boolean;
		onchange: (v: T) => void;
	}

	let { label, help = '', name, value, options, disabled = false, controlled = false, onchange }: Props = $props();

	const labelId = $props.id();
	// Значение варианта в id не кладём: в нём могут быть пробелы (describedby делит по ним).
	const helpId = (v: T) => `${labelId}-help-${options.findIndex((o) => o.value === v)}`;
	let root = $state<HTMLDivElement | null>(null);

	function pick(v: T): void {
		if (controlled) {
			// Браузер уже переставил отметку — вернуть её на текущее значение.
			for (const r of root?.querySelectorAll<HTMLInputElement>('input[type="radio"]') ?? []) {
				r.checked = r.value === value;
			}
		}
		onchange(v);
	}
</script>

{#snippet option(o: Props['options'][number])}
	<label class="radio-opt" class:is-disabled={disabled || o.disabled}>
		<input
			type="radio"
			{name}
			value={o.value}
			checked={value === o.value}
			disabled={disabled || o.disabled}
			aria-describedby={o.help ? helpId(o.value) : undefined}
			onchange={() => pick(o.value)}
		/>
		{o.label}
	</label>
{/snippet}

<div class="radios" role="radiogroup" aria-labelledby={labelId} bind:this={root}>
	<span class="radios-head">
		<span class="radios-label" id={labelId}>{label}</span>
		{#if help}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label })} />{/if}
	</span>
	<!-- Варианты — одним блоком: не помещаются рядом с подписью — уходят под
	     неё целиком, а не по одному под подпись. -->
	<div class="radios-options">
		{#each options as o (o.value)}
			{#if o.help}
				<!-- «?» вне <label>: щелчок по нему не выбирает вариант. -->
				<span class="radio-item">
					{@render option(o)}
					<FieldHint text={o.help} ariaLabel={m.ui_field_help_aria({ label: o.label })} />
					<!-- Описание варианта для экранного чтеца: подсказка «?» рисует текст, только пока открыта. -->
					<span id={helpId(o.value)} hidden>{o.help}</span>
				</span>
			{:else}
				{@render option(o)}
			{/if}
		{/each}
	</div>
</div>

<style>
	.radios {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px 22px;
		min-height: 34px;
		font-size: 14px;
	}
	.radios-head {
		display: inline-flex;
		align-items: center;
		min-width: 6.5rem;
	}
	.radios-options {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 8px 22px;
	}
	.radios-label {
		color: var(--color-text-muted);
	}
	.radio-opt {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		color: var(--color-text-primary);
		cursor: pointer;
	}
	.radio-opt input {
		width: 16px;
		height: 16px;
		margin: 0;
		accent-color: var(--color-accent);
		cursor: inherit;
	}
	.radio-item {
		display: inline-flex;
		align-items: center;
	}
	.radio-opt.is-disabled {
		color: var(--color-text-muted);
		cursor: not-allowed;
	}
	/* Телефон: подпись своей строкой, варианты — по одному в строке под ней. */
	@media (max-width: 760px) {
		.radios {
			flex-direction: column;
			align-items: flex-start;
			gap: 8px;
		}
		.radios-options {
			flex-direction: column;
			align-items: flex-start;
			gap: 8px;
		}
	}
</style>
