<script lang="ts">
	// Дополнительные настройки: DNS, служебные адреса и копии списков. Свёрнуты, пока не понадобились.
	import { ChevronDown } from 'lucide-svelte';
	import { Button, Checkbox, Input, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Model, ShoesState } from './api';
	import { cacheErrorText } from './errors';
	import { dnsFromText, dnsToText, plainDns, problems, setCache, type Draft, type Place } from './model';
	import Notice from './Notice.svelte';
	import SectionTable from './SectionTable.svelte';
	import { PROBLEMS } from './words';

	interface Props {
		draft: Draft;
		/** Сохранённая модель: прежний каталог копий — из неё. */
		base: Model;
		state: ShoesState | null;
		listTitle: (tag: string) => string;
		/** Отказ сохранения в этом разделе. */
		error?: { place: Place; text: string } | null;
		onedit: (d: Draft) => void;
		/** Свой ответ DNS; `null` — новый. */
		onopen: (index: number | null) => void;
	}

	let { draft, base, state: s, listTitle, error = null, onedit, onopen }: Props = $props();

	const id = $props.id();
	const model = $derived(draft.model);
	const set = (changes: Partial<Model>) => onedit({ ...draft, model: { ...model, ...changes } });

	const errorAt = (field: string) => (error?.place.field === field ? error.text : undefined);

	/** Введённое как есть, пока оно о тех же серверах: иначе запятая под курсором исчезала бы. */
	let typedDns = $state('');
	const dns = $derived(dnsFromText(typedDns).join() === model.dnsServers.join() ? typedDns : dnsToText(model.dnsServers));
	const plain = $derived(plainDns(model.dnsServers));
	const dnsProblem = $derived(problems(model).find((p) => p.place.field === 'dnsServers'));
	const dnsError = $derived(dnsProblem ? PROBLEMS[dnsProblem.kind]() : errorAt('dnsServers'));

	const pool = (changes: Partial<Model['fakeIp']>) => set({ fakeIp: { ...model.fakeIp, ...changes } });

	const kept = $derived(model.ruleCacheDir !== null);
	const cacheError = $derived(kept && s?.ruleCacheError ? s.ruleCacheError : null);

	/** Что здесь не в порядке: не даст сохранить или не даст запуститься без интернета. */
	const warning = $derived.by(() => {
		const broken = problems(model).find((p) => p.place.section === 'advanced');
		if (broken) return PROBLEMS[broken.kind]();
		return cacheError ? cacheErrorText(cacheError, listTitle) : '';
	});

	let open = $state(false);
	// Свёрнутый раздел не показал бы, что править. Свернуть обратно можно: раскрывает только новый повод.
	$effect(() => {
		if (error) open = true;
	});
	$effect(() => {
		if (warning) open = true;
	});
</script>

<div class="advanced">
	<button type="button" class="kv-link toggle" aria-expanded={open} aria-controls={id} onclick={() => (open = !open)}>
		{m.m_shoes_place_advanced()}
		<span class="chevron" class:open aria-hidden="true"><ChevronDown size={16} /></span>
		{#if warning && !open}
			<StatusDot variant="warning" />
			<span class="sr-only">{warning}</span>
		{/if}
	</button>
	<div {id} hidden={!open}>
		<h3>{m.m_shoes_dns_section()}</h3>
		<div class="field">
			<Input
				label={m.m_shoes_dns_servers()}
				value={dns}
				error={dnsError}
				hint={plain ? undefined : m.m_shoes_dns_plain()}
				describedBy={plain && !dnsError ? `${id}-plain` : undefined}
				rows={2}
				spellcheck={false}
				oninput={(v) => {
					typedDns = v;
					set({ dnsServers: dnsFromText(v) });
				}}
				fullWidth
			/>
		</div>
		{#if plain}
			<div id="{id}-plain"><Notice tone="warn">{m.m_shoes_dns_plain()}</Notice></div>
		{/if}
		<div class="check">
			<Checkbox label={m.m_shoes_suppress_https()} checked={model.suppressHttps} onchange={(on) => set({ suppressHttps: on })} />
		</div>

		<h3>{m.m_shoes_rewrites_title()}</h3>
		<SectionTable id="shoes-rewrite" columns={[m.m_shoes_col_name(), m.m_shoes_col_address()]} empty={model.rewrites.length === 0}>
			{#each model.rewrites as r, i (i)}
				<tr>
					<td class="main">
						<button type="button" class="kv-link" onclick={() => onopen(i)}>{r.pattern}</button>
						{#if error?.place.index === i}<small class="bad">{error.text}</small>{/if}
					</td>
					<td><span class="phone">{m.m_shoes_col_address()}:</span> {r.addresses.join(', ')}</td>
				</tr>
			{/each}
			{#snippet actions()}
				<Button size="md" onclick={() => onopen(null)}>{m.m_shoes_rewrite_add()}</Button>
			{/snippet}
		</SectionTable>

		<h3>{m.m_shoes_pools_title()}</h3>
		<p class="kv-desc">{m.m_shoes_pools_desc()}</p>
		<div class="field">
			<Input
				label="IPv4"
				value={model.fakeIp.ipv4Range}
				error={model.fakeIp.enabled && model.fakeIp.ipv4Range === '' ? m.m_shoes_field_pool() : errorAt('fakeIp.ipv4Range')}
				spellcheck={false}
				oninput={(v) => pool({ ipv4Range: v.trim() })}
				fullWidth
			/>
		</div>
		<div class="field">
			<Input
				label="IPv6"
				value={model.fakeIp.ipv6Range ?? ''}
				error={errorAt('fakeIp.ipv6Range')}
				spellcheck={false}
				oninput={(v) => pool({ ipv6Range: v.trim() || null })}
				fullWidth
			/>
		</div>

		<h3>{m.m_shoes_copies_title()}</h3>
		<div class="check">
			<Checkbox label={m.m_shoes_copies()} checked={kept} onchange={(on) => onedit(setCache(draft, on, base))} />
		</div>
		{#if errorAt('ruleCacheDir')}
			<Notice tone="warn">{errorAt('ruleCacheDir')}</Notice>
		{/if}
		{#if cacheError}
			<Notice tone="warn" details={cacheError.message}>{cacheErrorText(cacheError, listTitle)}</Notice>
		{/if}
	</div>
</div>

<style>
	.advanced {
		margin-top: 8px;
	}

	.toggle {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}

	.chevron {
		display: inline-flex;
	}

	.chevron.open {
		transform: rotate(180deg);
	}

	h3 {
		margin: 20px 0 0;
		font-size: 15px;
		font-weight: 500;
	}

	.field {
		max-width: 350px;
		margin-top: 18px;
	}

	.check {
		max-width: 480px;
		margin-top: 8px;
	}
</style>
