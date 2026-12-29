<!-- Окно источника узлов у обоих движков: вид, адрес или ссылки; своё движка — под ними. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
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
		/** Всё ли заполнено; без него — что-то введено. */
		ready?: (kind: SourceKind, value: string) => boolean;
		doneLabel?: string;
		/** Что ввели: в черновик. */
		ondone: (kind: SourceKind, value: string) => void;
		onclose: () => void;
		/** Над переключателем вида. */
		head?: Snippet;
		/** Своё движка: подписка или ссылка. */
		extra?: Snippet<[SourceKind, string]>;
		/** Показать скрытое сохранённое в поле; без него кнопки нет. */
		reveal?: () => Promise<string>;
		hint?: string;
		many?: boolean;
	}

	let { title, source, touched = false, check, ready, doneLabel, ondone, onclose, head, extra, reveal, hint, many }: Props = $props();

	// svelte-ignore state_referenced_locally
	const from = source ?? { kind: 'subscription' as const, value: '' };
	let kind = $state<SourceKind>(from.kind);
	let value = $state(from.value);
	/** Показанное человеком ещё не правка. */
	let shown = $state(from.value);
	let revealing = $state(false);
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

	async function look() {
		revealing = true;
		try {
			shown = value = await reveal!();
		} finally {
			revealing = false;
		}
	}
</script>

<EditDrawer
	{title}
	{doneLabel}
	ready={ready ? ready(kind, value) : value.trim() !== ''}
	touched={touched || value !== shown}
	ondone={done}
	{onclose}
>
	{@render head?.()}
	<SourceFields {kind} {value} {hint} {many} fixed={source !== null} onkind={pickKind} onvalue={(v) => (value = v)} />
	{#if reveal && value === ''}
		<div><Button variant="link" loading={revealing} onclick={() => void look()}>{m.m_proxy_reveal()}</Button></div>
	{/if}
	{#if problem}<Notice tone="error">{problem}</Notice>{/if}
	{@render extra?.(kind, value)}
</EditDrawer>
