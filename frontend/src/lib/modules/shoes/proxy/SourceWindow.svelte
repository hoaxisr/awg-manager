<!-- Новый прокси или источник узлов. Подписка: «скачали все, показали, выбрали, сохранили» (P52) — предпросмотр
раньше сохранения; ссылки сохраняются сразу. Адрес сохранённого скрыт, пока не нажали «Показать» (P57). -->
<script lang="ts">
	import MoreSettings from '$lib/components/routing/MoreSettings.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { SourceDrawer, type SourceKind } from '$lib/components/routing/proxy';
	import { Button, Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { headersOf, headersText } from '$lib/utils/headerText';
	import type { Model } from '../api';
	import { addSource, createProxy, removeProxy, revealSource, updateSource, type Conditions, type Profile, type Proxy, type Saved, type Source } from './api';
	import { fits } from './conditions';
	import ConditionsPanel from './ConditionsPanel.svelte';
	import { SourcePreview } from './preview.svelte';
	import { proxyErrorText } from './proxyWords';

	interface Props {
		/** `null` — прокси новый: сначала он, потом источник. */
		proxy: Proxy | null;
		/** `null` — источник новый. */
		source: Source | null;
		model: Model | null;
		/** Сохранено: ответ модуля (у ссылок — с пропущенными строками). */
		onsaved: (saved: Saved) => void;
		onclose: () => void;
	}

	let { proxy, source, model, onsaved, onclose }: Props = $props();

	// svelte-ignore state_referenced_locally
	const saved = source?.kind === 'subscription' ? source : null;
	// svelte-ignore state_referenced_locally
	const others = (proxy?.sources ?? []).reduce((sum, s) => sum + (s.id === source?.id ? 0 : s.nodes), 0);

	let title = $state('');
	let profile = $state<Profile>(saved?.profile ?? 'clash');
	let headers = $state('');
	/** Не тронутые и не показанные заголовки сохранённой подписки не присылаются: остаются прежние. */
	let headersTouched = $state(false);
	/** Показанный адрес — ещё прежний. */
	let shownUrl = $state('');
	let hours = $state(String(saved?.refreshHours ?? 24));
	let conditions = $state.raw<Conditions>({ keep: saved?.keep ?? [], drop: saved?.drop ?? [] });
	let look = $state.raw<SourcePreview | null>(null);
	/** Что было в полях, когда качали: иное — скачать заново. */
	let looked = $state('');
	let looking = $state(false);
	let saving = $state(false);
	let gone = $state(false);
	let failed = $state.raw<unknown>(null);

	const refusal = $derived(failed === null ? (look?.error ? proxyErrorText(look.error, model ?? undefined) : null) : proxyErrorText(failed, model ?? undefined));
	const sign = (url: string) => JSON.stringify([url.trim(), profile, headers]);
	const insecure = (url: string) => /^\s*http:\/\//i.test(url);
	/** `null` — в поле не «Имя: значение». */
	const ownHeaders = $derived.by(() => {
		const found = headersOf(headers);
		return found && Object.entries(found).map(([name, value]) => ({ name, value }));
	});
	const current = (url: string) => look?.result != null && looked === sign(url);
	/** Введено ли то, ради чего надо качать заново (у сохранённой пустое поле — прежний адрес). */
	const changed = (url: string) => !['', shownUrl].includes(url.trim()) || (saved !== null && (profile !== saved.profile || headersTouched));
	const allowed = () => {
		const taken = look!.result!.nodes.filter((n) => n.state === 'in').length;
		return fits(taken, others);
	};

	function ready(kind: SourceKind, value: string): boolean {
		if (saving || (proxy === null && title.trim() === '')) return false;
		if (kind === 'links') return value.trim() !== '';
		if (ownHeaders === null || insecure(value) || !/^\d+$/.test(hours.trim())) return false;
		if (current(value)) return allowed();
		return saved !== null && !changed(value) && look?.result == null;
	}

	async function download(url: string) {
		looking = true;
		failed = null;
		gone = false;
		const asked = { profile, ...(saved && !headersTouched ? {} : { headers: ownHeaders ?? [] }), ...conditions };
		const next = new SourcePreview(
			saved ? { proxy: proxy!.id, source: saved.id, ...asked, ...(url.trim() ? { url: url.trim() } : {}) } : { url: url.trim(), ...asked },
		);
		look = next;
		looked = sign(url);
		await next.download();
		looking = false;
	}

	function filter(next: Conditions) {
		conditions = next;
		void look?.filter(next.keep, next.drop);
	}

	/** Прокси нет — создаётся здесь же; источник не принят — пустой прокси не остаётся. */
	async function into(send: (id: string) => Promise<Saved>): Promise<Saved> {
		if (proxy) return send(proxy.id);
		const made = await createProxy({ title: title.trim() });
		try {
			return await send(made.id);
		} catch (e) {
			await removeProxy(made.id).catch(() => {});
			throw e;
		}
	}

	async function save(kind: SourceKind, value: string) {
		saving = true;
		failed = null;
		gone = false;
		try {
			let answer: Saved | null = null;
			if (kind === 'links') {
				answer = await into((id) =>
					source ? updateSource(id, source.id, { text: value }) : addSource(id, { kind: 'links', text: value }),
				);
			} else {
				const rest = { ...conditions, refreshHours: Number(hours.trim()) };
				if (look?.result) {
					const sent = await look.save(async (preview) => {
						answer = await into((id) =>
							source ? updateSource(id, source.id, { preview, ...rest }) : addSource(id, { kind: 'subscription', preview, ...rest }),
						);
					});
					if (!sent) gone = true;
				} else answer = await updateSource(proxy!.id, source!.id, rest);
			}
			if (answer) onsaved(answer);
		} catch (e) {
			failed = e;
		}
		saving = false;
	}

	async function reveal(): Promise<string> {
		failed = null;
		try {
			const shown = await revealSource(proxy!.id, source!.id);
			if ('links' in shown) return shown.links.join('\n');
			headers = headersText(Object.fromEntries(shown.headers.map((h) => [h.name, h.value])));
			return (shownUrl = shown.url);
		} catch (e) {
			failed = e;
			return '';
		}
	}

	// svelte-ignore state_referenced_locally
	const seed = source && { kind: source.kind === 'links' ? ('links' as const) : ('subscription' as const), value: '' };
</script>

<SourceDrawer
	title={proxy === null ? m.m_proxy_new() : source ? m.m_proxy_edit() : m.m_proxy_source_add()}
	source={seed}
	touched={title !== '' || headersTouched || look !== null}
	{ready}
	doneLabel={proxy === null ? m.common_add() : m.common_save()}
	ondone={(kind, value) => void save(kind, value)}
	{onclose}
	reveal={source ? reveal : undefined}
	hint={saved ? m.m_shoes_proxy_url_hidden({ host: saved.host ?? '' }) : source ? m.m_shoes_proxy_links_hidden() : undefined}
	many={source !== null}
>
	{#snippet head()}
		{#if proxy === null}
			<Input label={m.m_proxy_name()} bind:value={title} fullWidth autofocus />
		{/if}
	{/snippet}
	{#snippet extra(kind: SourceKind, value: string)}
		{#if kind === 'subscription'}
			{#if insecure(value)}<Notice tone="error">{m.m_shoes_proxy_error_https_only()}</Notice>{/if}
			<div>
				<Button size="md" loading={looking} disabled={insecure(value) || (!saved && !value.trim())} onclick={() => void download(value)}>
					{m.m_shoes_proxy_download()}
				</Button>
			</div>
			<MoreSettings force={profile !== 'clash' || headers !== '' || saved?.hasHeaders === true || hours.trim() !== '24'}>
				<Dropdown
					label={m.m_shoes_proxy_profile()}
					help={m.m_shoes_proxy_profile_help()}
					value={profile}
					options={[
						{ value: 'clash', label: 'Clash (mihomo)' },
						{ value: 'v2rayN', label: 'v2rayN' },
						{ value: 'happ', label: 'Happ' },
					]}
					fullWidth
					onchange={(v) => (profile = v as Profile)}
				/>
				<Input
					label={m.m_shoes_proxy_headers()}
					hint={ownHeaders === null
						? m.m_shoes_proxy_headers_bad()
						: saved?.hasHeaders && !headersTouched && headers === ''
							? m.m_shoes_proxy_headers_hidden()
							: m.m_shoes_proxy_headers_hint()}
					rows={2}
					spellcheck={false}
					autocomplete="off"
					value={headers}
					oninput={(v) => ((headers = v), (headersTouched = true))}
					fullWidth
				/>
				<Input label={m.m_shoes_proxy_hours()} inputmode="numeric" bind:value={hours} fullWidth />
			</MoreSettings>
		{/if}
		{#if gone}<Notice tone="warn">{m.m_shoes_proxy_error_preview_gone()}</Notice>{/if}
		{#if refusal}<Notice tone="error">{refusal}</Notice>{/if}
		{#if kind === 'subscription' && look?.result}
			{#if looked !== sign(value)}<Notice tone="warn">{m.m_shoes_proxy_download_again()}</Notice>{/if}
			<ConditionsPanel nodes={look.result.nodes} {conditions} {others} onchange={filter} />
		{/if}
	{/snippet}
</SourceDrawer>
