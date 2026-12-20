<script lang="ts" module>
	/** Годный порт: целое в min..max. Одна проверка для поля и для запрета записи в редакторах. */
	export function isValidPort(n: number | undefined, min = 1, max = 65535): boolean {
		return n !== undefined && Number.isInteger(n) && n >= min && n <= max;
	}
</script>

<script lang="ts">
	// Поле порта редакторов «Серверов». Держит текст ввода, а не число:
	// ui/Input отдаёт строку, и число из очищенного поля (0) вернулось бы в поле
	// «0». Здесь очищенное поле остаётся пустым, наружу уходит 0. Ошибка — по
	// числу: пусто — «Укажите порт» (если обязателен), 0 и вне min–max —
	// диапазон; редактор с таким портом запрос не шлёт.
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

	const ownError = $derived.by(() => {
		if (!text.trim()) return required ? m.servers_port_required() : undefined;
		return isValidPort(value, Number(min), Number(max)) ? undefined : m.servers_port_range({ min, max });
	});
	const shownError = $derived(error || ownError);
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
