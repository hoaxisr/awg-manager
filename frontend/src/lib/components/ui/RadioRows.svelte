<!-- Выбор одной строки из нескольких: название, мелко под ним и приписка справа. -->
<script lang="ts" generics="T extends string | number">
	interface Row {
		value: T;
		label: string;
		note?: string;
		side?: string;
		disabled?: boolean;
	}

	interface Props {
		/** Имя группы для диктора. */
		label: string;
		rows: Row[];
		value: T;
		disabled?: boolean;
		onchange: (value: T) => void;
	}

	let { label, rows, value, disabled = false, onchange }: Props = $props();
	const name = $props.id();
</script>

<div role="radiogroup" aria-label={label}>
	{#each rows as row (row.value)}
		<label class:on={row.value === value} class:off={row.disabled}>
			<input type="radio" {name} checked={row.value === value} disabled={disabled || row.disabled} onchange={() => onchange(row.value)} />
			<span class="name">{row.label}{#if row.note}<small>{row.note}</small>{/if}</span>
			{#if row.side}<span class="side">{row.side}</span>{/if}
		</label>
	{/each}
</div>

<style>
	label {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 10px 8px;
		border-bottom: 1px solid var(--color-border);
		font-size: 14px;
		color: var(--color-text-primary);
		cursor: pointer;
	}
	.on {
		background: var(--color-bg-tertiary);
		border-radius: var(--radius-sm);
	}
	.off,
	small {
		color: var(--color-text-muted);
	}
	.off {
		cursor: default;
	}
	input {
		flex: none;
		width: 16px;
		height: 16px;
		margin: 0;
		accent-color: var(--color-accent);
	}
	.name {
		flex: 1;
		min-width: 0;
	}
	small {
		display: block;
		font-size: 13px;
	}
	.side {
		white-space: nowrap;
	}
</style>
