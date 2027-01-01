<script lang="ts">
	// Настройки движка: серверы DNS, служебные адреса, свои ответы DNS и копии списков.
	import { Button, Card, Checkbox, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import DnsServersCard from '$lib/components/routing/DnsServersCard.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import type { Model, ShoesState } from './api';
	import { cacheErrorText } from './errors';
	import PolicyCard from './PolicyCard.svelte';
	import { policyOf, problems, setCache, type Draft, type Place } from './model';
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
		/** Свой сервер DNS или свой ответ DNS; `null` — новый. */
		onopen: (kind: 'dns' | 'rewrite', index: number | null) => void;
	}

	let { draft, base, state: s, listTitle, error = null, onedit, onopen }: Props = $props();

	const model = $derived(draft.model);
	const set = (changes: Partial<Model>) => onedit({ ...draft, model: { ...model, ...changes } });
	const pool = (changes: Partial<Model['fakeIp']>) => set({ fakeIp: { ...model.fakeIp, ...changes } });

	const errorAt = (field: string) => (error?.place.field === field ? error.text : undefined);
	const dnsProblem = $derived(problems(model).find((p) => p.place.field === 'dnsServers'));

	const kept = $derived(model.ruleCacheDir !== null);
	const cacheError = $derived(kept && s?.ruleCacheError ? s.ruleCacheError : null);
</script>

<div class="grid">
	<DnsServersCard
		servers={model.dnsServers}
		error={dnsProblem ? PROBLEMS[dnsProblem.kind]() : errorAt('dnsServers')}
		onchange={(dnsServers) => set({ dnsServers })}
		onopen={(index) => onopen('dns', index)}
	>
		<div class="check">
			<Checkbox label={m.common_drop_https()} help={m.common_drop_https_help()} checked={model.suppressHttps} onchange={(on) => set({ suppressHttps: on })} />
		</div>
	</DnsServersCard>

	<div class="column">
		<PolicyCard
			enabled={model.policy.enabled}
			saved={base.policy.enabled}
			onchange={(enabled) => set({ policy: policyOf(model, base, enabled) })}
		/>

		<Card>
			<h2 class="kv-title">{m.m_shoes_pools_title()}</h2>
			<p class="kv-desc">{m.m_shoes_pools_desc()}</p>
			<div class="pair">
				<Input
					label="IPv4"
					value={model.fakeIp.ipv4Range}
					error={model.fakeIp.enabled && model.fakeIp.ipv4Range === '' ? m.m_shoes_field_pool() : errorAt('fakeIp.ipv4Range')}
					spellcheck={false}
					oninput={(v) => pool({ ipv4Range: v.trim() })}
					fullWidth
				/>
				<Input
					label="IPv6"
					value={model.fakeIp.ipv6Range ?? ''}
					error={errorAt('fakeIp.ipv6Range')}
					spellcheck={false}
					oninput={(v) => pool({ ipv6Range: v.trim() || null })}
					fullWidth
				/>
			</div>
		</Card>

		<Card>
			<div id="rows-rewrite">
				<h2 class="kv-title">{m.m_shoes_rewrites_title()}</h2>
				<p class="kv-desc">{m.m_shoes_rewrites_desc()}</p>
				{#each model.rewrites as r, i (i)}
					<div class="kv-row" data-row>
						<span class="name"><Button variant="link" onclick={() => onopen('rewrite', i)}>{r.pattern}</Button></span>
						<span class="kv-value">{r.addresses.join(', ')}</span>
						{#if error?.place.index === i}<small class="bad">{error.text}</small>{/if}
					</div>
				{/each}
				<div class="kv-actions" data-add><Button size="md" onclick={() => onopen('rewrite', null)}>{m.m_shoes_rewrite_add()}</Button></div>
			</div>
		</Card>

		<Card>
			<h2 class="kv-title">{m.m_shoes_copies_title()}</h2>
			<Checkbox label={m.m_shoes_copies()} help={m.m_shoes_copies_desc()} checked={kept} onchange={(on) => onedit(setCache(draft, on, base))} />
			{#if errorAt('ruleCacheDir')}
				<Notice tone="warn">{errorAt('ruleCacheDir')}</Notice>
			{/if}
			{#if cacheError}
				<Notice tone="warn" details={cacheError.message}>{cacheErrorText(cacheError, listTitle)}</Notice>
			{/if}
		</Card>
	</div>
</div>

<style>
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(340px, 100%), 1fr));
		align-items: start;
		gap: 12px;
	}

	.column {
		display: grid;
		gap: 12px;
		min-width: 0;
	}

	.pair {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(150px, 100%), 1fr));
		gap: 16px 12px;
		margin-top: 16px;
	}

	.check {
		margin-top: 14px;
	}

	.name,
	.kv-value {
		overflow-wrap: anywhere;
	}

	.name {
		min-width: 0;
	}

	.name > :global(.kv-link) {
		text-align: left;
	}

	.bad {
		grid-column: 1 / -1;
		font-size: 13px;
		color: var(--color-error);
	}
</style>
