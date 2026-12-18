<script lang="ts" generics="T extends string">
	interface Props {
		label: string;
		/** Имя группы радиокнопок: уникально на странице. */
		name: string;
		value: T;
		options: { value: T; label: string; disabled?: boolean }[];
		disabled?: boolean;
		onchange: (v: T) => void;
	}

	let { label, name, value, options, disabled = false, onchange }: Props = $props();
</script>

<div class="radios" role="radiogroup" aria-label={label}>
	<span class="radios-label">{label}</span>
	{#each options as o (o.value)}
		<label class="radio-opt" class:is-disabled={disabled || o.disabled}>
			<input
				type="radio"
				{name}
				value={o.value}
				checked={value === o.value}
				disabled={disabled || o.disabled}
				onchange={() => onchange(o.value)}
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
