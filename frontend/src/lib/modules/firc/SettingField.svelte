<!-- Одно поле настроек по его ключу; значение и запись — у вызывающего. -->
<script lang="ts">
	import { Dropdown, Input, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Iface } from './groupTypes';
	import { FIELDS, type Raw } from './settingKeys';

	interface Props {
		key: string;
		value: Raw;
		disabled?: boolean;
		/** Действует после перезапуска. */
		restart?: boolean;
		/** `fircd` не принял это значение. */
		refused?: boolean;
		/** Вместо постоянной подписи поля. */
		hint?: string;
		interfaces?: Iface[];
		onchange: (value: Raw) => void;
	}

	let { key, value, disabled = false, restart = false, refused = false, hint, interfaces = [], onchange }: Props = $props();

	const field = $derived(FIELDS[key]);
	const note = $derived(
		[hint ?? field.hint?.(), restart ? m.m_firc_set_after_restart() : ''].filter(Boolean).join('. '),
	);
	const error = $derived(refused ? m.m_firc_set_refused() : undefined);
	/** Выбранный, которого на роутере нет, из списка не пропадает. */
	const options = $derived([
		{ value: '', label: m.m_firc_set_default_route() },
		...interfaces
			.filter((i) => !['blackhole', 'block', 'dns', 'hosts'].includes(i.id))
			.map((i) => ({ value: i.id, label: i.name ?? i.ndmsName ?? i.id })),
		...(value && !interfaces.some((i) => i.id === value) ? [{ value: String(value), label: String(value) }] : []),
	]);
</script>

{#if field.kind === 'toggle'}
	<div>
		<Toggle
			size="sm"
			spinner="overlay"
			controlled
			label={field.label()}
			hint={note}
			checked={value === true}
			{disabled}
			{onchange}
		/>
		{#if error}<small class="bad" role="alert">{error}</small>{/if}
	</div>
{:else if field.kind === 'iface'}
	<Dropdown label={field.label()} hint={note || undefined} {error} value={String(value)} {options} {disabled} fullWidth {onchange} />
{:else}
	<Input
		label={field.label()}
		hint={note || undefined}
		{error}
		value={String(value)}
		rows={field.kind === 'names' ? 2 : undefined}
		inputmode={field.kind === 'number' ? 'numeric' : undefined}
		spellcheck={false}
		{disabled}
		oninput={onchange}
		fullWidth
	/>
{/if}

<style>
	.bad {
		display: block;
		font-size: 13px;
		color: var(--color-error);
	}
</style>
