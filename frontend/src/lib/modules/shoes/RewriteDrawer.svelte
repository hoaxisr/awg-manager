<script lang="ts">
	// Свой ответ DNS: имя и адреса, которые за него отвечает движок.
	import { untrack } from 'svelte';
	import { Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import type { Model, Rewrite } from './api';
	import { edited, parseAddresses, parsePattern } from './model';
	import { fieldErrors } from './words';

	interface Props {
		/** `null` — новый. */
		index: number | null;
		model: Model;
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		touched?: boolean;
		ondone: (r: Rewrite) => void;
		onclose: () => void;
		ondelete: () => void;
	}

	let { index, model, busy = false, touched = $bindable(false), ondone, onclose, ondelete }: Props = $props();

	const from = untrack(() => (index === null ? null : model.rewrites[index]));
	let name = $state(from?.pattern ?? '');
	let text = $state(from?.addresses.join('\n') ?? '');
	/** Поля, из которых уже ушли: в недописанном ошибку не ищем. */
	let left = $state({ name: false, text: false });

	const pattern = $derived(name === from?.pattern ? name : parsePattern(name));
	const known = $derived(pattern !== null && model.rewrites.some((r, i) => i !== index && parsePattern(r.pattern) === pattern));
	const addresses = $derived(edited(text, from?.addresses ?? [], parseAddresses));
	const nameError = $derived.by(() => {
		if (known) return m.m_shoes_rewrite_known();
		return left.name && pattern === null ? m.m_shoes_rewrite_bad_name() : undefined;
	});

	const typed = $derived(name !== (from?.pattern ?? '') || text !== (from?.addresses.join('\n') ?? ''));
	$effect(() => {
		touched = typed;
	});
</script>

<EditDrawer
	title={from ? m.m_shoes_rewrite_title() : m.m_shoes_rewrite_new()}
	ready={!busy && pattern !== null && !known && addresses.values.length > 0 && addresses.errors.length === 0}
	touched={typed}
	ondone={() => pattern !== null && ondone({ ...from, pattern, addresses: addresses.values })}
	{onclose}
	ondelete={from && !busy ? ondelete : undefined}
>
	<Input
		label={m.m_shoes_col_name()}
		hint={m.m_shoes_rewrite_name_hint()}
		error={nameError}
		value={name}
		autofocus={from === null}
		spellcheck={false}
		oninput={(v) => (name = v)}
		onblur={() => (left.name = true)}
		fullWidth
	/>
	<Input
		rows={3}
		label={m.m_shoes_rewrite_addresses()}
		hint={m.m_shoes_rewrite_addresses_hint()}
		error={left.text ? fieldErrors(addresses.errors, m.m_shoes_line_not_net) : undefined}
		value={text}
		spellcheck={false}
		oninput={(v) => (text = v)}
		onblur={() => (left.text = true)}
		fullWidth
	/>
</EditDrawer>
