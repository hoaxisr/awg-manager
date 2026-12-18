<script lang="ts" generics="T extends string">
	interface Props {
		label: string;
		/** Имя группы радиокнопок: уникально на странице. */
		name: string;
		value: T;
		options: { value: T; label: string; disabled?: boolean }[];
		disabled?: boolean;
		/**
		 * Как у Toggle: выбор не применяется сам — отметка остаётся на `value`,
		 * пока родитель его не сменит (нужно, когда onchange сохраняет и может
		 * не сохранить).
		 */
		controlled?: boolean;
		onchange: (v: T) => void;
	}

	let { label, name, value, options, disabled = false, controlled = false, onchange }: Props = $props();

	const labelId = $props.id();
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

<div class="radios" role="radiogroup" aria-labelledby={labelId} bind:this={root}>
	<span class="radios-label" id={labelId}>{label}</span>
	{#each options as o (o.value)}
		<label class="radio-opt" class:is-disabled={disabled || o.disabled}>
			<input
				type="radio"
				{name}
				value={o.value}
				checked={value === o.value}
				disabled={disabled || o.disabled}
				onchange={() => pick(o.value)}
			/>
			{o.label}
		</label>
	{/each}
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
	.radios-label {
		min-width: 6.5rem;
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
	.radio-opt.is-disabled {
		color: var(--color-text-muted);
		cursor: not-allowed;
	}
</style>
