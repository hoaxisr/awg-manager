<script lang="ts">
	// Поле порта редакторов «Серверов». Держит текст ввода, а не число:
	// ui/Input отдаёт строку, и число из очищенного поля (0) вернулось бы в поле
	// «0». Здесь очищенное поле остаётся пустым, наружу уходит 0 и (для
	// обязательного порта) видна ошибка; редактор с портом 0 запрос не шлёт.
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Input } from '$lib/components/ui';

	interface Props {
		value: number | undefined;
		label: string;
		help?: string;
		id?: string;
		min?: string;
		max?: string;
		placeholder?: string;
		error?: string;
		disabled?: boolean;
		/** false — пустое поле значит «по умолчанию» (уходит 0), без ошибки. */
		required?: boolean;
	}

	let {
		value = $bindable(),
		label,
		help,
		id,
		min = '1',
		max = '65535',
		placeholder,
		error,
		disabled = false,
		required = true,
	}: Props = $props();

	const show = (n: number | undefined) => (n ? String(n) : '');
	let text = $state(untrack(() => show(value)));
	let emitted = $state(untrack(() => value));

	// Значение сменили снаружи (подстановка, сброс) — показать его.
	$effect(() => {
		const v = value;
		if (v !== untrack(() => emitted)) {
			text = show(v);
			emitted = v;
		}
	});

	function input(v: string): void {
		text = v;
		const n = v.trim() === '' ? 0 : Number(v);
		emitted = Number.isFinite(n) ? n : 0;
		value = emitted;
	}

	const shownError = $derived(error || (required && !text.trim() ? m.servers_port_required() : undefined));
</script>

<Input
	type="number"
	{label}
	{help}
	{id}
	{min}
	{max}
	{placeholder}
	{disabled}
	error={shownError}
	fullWidth
	value={text}
	oninput={input}
/>
