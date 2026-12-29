<!-- Окно источника узлов у обоих движков: вид, адрес или ссылки; своё движка — под ними. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import EditDrawer from '../EditDrawer.svelte';
	import Notice from '../Notice.svelte';
	import SourceFields, { type SourceKind } from './SourceFields.svelte';

	interface Props {
		title: string;
		/** `null` — новый: вид выбирают, поле пустое. */
		source: { kind: SourceKind; value: string } | null;
		/** Своё движка изменено. */
		touched?: boolean;
		/** Чего не примет движок; в ответ введённое не включать. */
		check?: (kind: SourceKind, value: string) => string | null;
		/** Что ввели: в черновик. */
		ondone: (kind: SourceKind, value: string) => void;
		onclose: () => void;
		/** Своё движка: подписка или ссылка. */
		extra?: Snippet<[SourceKind, string]>;
	}

	let { title, source, touched = false, check, ondone, onclose, extra }: Props = $props();

	// svelte-ignore state_referenced_locally
	const from = source ?? { kind: 'subscription' as const, value: '' };
	let kind = $state<SourceKind>(from.kind);
	let value = $state(from.value);
	let tried = $state(false);
	const problem = $derived(tried ? (check?.(kind, value) ?? null) : null);

	function done() {
		tried = true;
		if (!check?.(kind, value)) ondone(kind, value);
	}

	/** Другой вид — другое поле: прежний ввод не переносится. */
	function pickKind(next: typeof kind) {
		kind = next;
		value = '';
		tried = false;
	}
</script>

<EditDrawer {title} ready={value.trim() !== ''} touched={touched || value !== from.value} ondone={done} {onclose}>
	<SourceFields
		{kind}
		{value}
		fixed={source !== null}
		onkind={pickKind}
		onvalue={(v) => (value = v)}
	/>
	{#if problem}<Notice tone="error">{problem}</Notice>{/if}
	{@render extra?.(kind, value)}
</EditDrawer>
