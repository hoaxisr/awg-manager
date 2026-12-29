<!-- Одно поле маскировки: подпись, подсказка к параметру, отказ. -->
<script lang="ts">
	import { Input } from '$lib/components/ui';
	import { awgParamHints } from '$lib/utils/awgParamHints';

	interface Props {
		/** Имя параметра: по нему подсказка. */
		name: string;
		label: string;
		id: string;
		/** Числовое: пустое поле — `null`, как у `bind:value` на `type="number"`. */
		number?: boolean;
		value: string | number | null | undefined;
		oninput: (v: string & number) => void;
		help?: string;
		error?: string;
		placeholder?: string;
	}

	let { name, label, id, number = false, value, oninput, help, error, placeholder }: Props = $props();

	const hint = $derived(help ?? awgParamHints()[name]);
</script>

<Input
	{id}
	type={number ? 'number' : 'text'}
	{label}
	help={hint}
	{error}
	{placeholder}
	spellcheck={number ? undefined : false}
	fullWidth
	value={String(value ?? '')}
	oninput={(v) => oninput((number ? (v === '' ? null : Number(v)) : v) as string & number)}
/>
