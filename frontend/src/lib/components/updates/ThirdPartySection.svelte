<!-- Сторонний компонент: ссылка или файл → что получено → установка. Архив ядро держит до подтверждения. -->
<script lang="ts">
	import { onDestroy, onMount, tick } from 'svelte';
	import { cancelPending, confirmThirdParty, probeThirdParty, THIRD_ARCHIVE_MAX_BYTES, type Pending } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, Input } from '$lib/components/ui';
	import { formatBytes } from '$lib/utils/format';
	import type { ComponentsState } from './componentsState.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import type { Swap } from './replace';
	import ThirdPartyDropZone from './ThirdPartyDropZone.svelte';
	import ThirdPartyFilePick from './ThirdPartyFilePick.svelte';
	import ThirdPartyPending from './ThirdPartyPending.svelte';
	import { takeHanded, ThirdPartyUpload } from './thirdPartyUpload.svelte';
	import { failures, progressText, refusal, thirdFailureTitle, titleOf } from './view';

	interface Props {
		state: ComponentsState;
		/** Ядро приняло установку. */
		onconfirmed: () => void;
	}

	// `state` в разметке занял бы имя руны.
	let { state: components, onconfirmed }: Props = $props();

	const catalog = $derived(components.catalog);
	const operation = $derived(catalog?.operation ?? null);
	const probing = $derived(operation?.kind === 'probe');
	const pending = $derived(catalog?.pending ?? null);

	const title = (name: string) => (catalog ? titleOf(name, components.list ?? [], catalog, locale.current) : name);

	/** Кого обновляли, пока окно открыто: отказ установленного ядро кладёт к отказам компонентов, а не в `probeError`. */
	let updating = $state<string | null>(null);
	$effect(() => {
		if (probing) updating = operation?.name ?? null;
	});
	const failed = $derived.by(() => {
		if (!catalog) return;
		if (catalog.probeError) return { title: thirdFailureTitle(catalog.probeError, locale.current), error: catalog.probeError };
		const f = probing ? undefined : failures(components.list ?? [], catalog, locale.current).find((f) => f.name === updating);
		return f && { title: f.title, error: catalog.errors[f.name] };
	});

	let url = $state('');
	const request = new Request();
	const uploader = new ThirdPartyUpload();
	let errorAbout = $state<'own' | 'file'>('own');

	const maxArchiveSize = $derived(formatBytes(THIRD_ARCHIVE_MAX_BYTES, 0));
	const canUpload = $derived(!probing && !pending && !uploader.uploading && !request.busy && operation === null);

	onDestroy(() => uploader.dispose());

	/** Занято, пока ответ не виден на странице: до перечитывания показано прежнее. */
	function send(call: () => Promise<unknown>): Promise<boolean> {
		return request.run(async () => {
			try {
				await call();
			} finally {
				await components.reload();
			}
		});
	}

	const listed = $derived(catalog?.external.filter((e) => !e.installed) ?? []);

	async function check(link: string, sent?: () => void): Promise<void> {
		if (!link || operation) return;
		updating = null;
		errorAbout = 'own';
		await send(async () => {
			await probeThirdParty(link);
			sent?.();
		});
	}

	async function probe(e: SubmitEvent): Promise<void> {
		e.preventDefault();
		// В ссылке бывает ключ доступа: дальше показывается только адрес от ядра.
		await check(url, () => (url = ''));
	}

	async function upload(file: File): Promise<void> {
		updating = null;
		errorAbout = 'file';
		await uploader.start(file, {
			maxLabel: maxArchiveSize,
			run: send,
			onError: (err) => (request.error = err),
		});
	}

	async function confirm({ name, sha256 }: Pending, swap: Swap | null): Promise<void> {
		errorAbout = 'own';
		const done = await send(async () => {
			await confirmThirdParty(sha256, swap?.old);
			updating = name;
			components.swap = swap;
		});
		if (done) onconfirmed();
	}

	let section = $state<HTMLElement>();
	// Окно открыли ради идущей загрузки, скачанного или выбранного файла — а раздел внизу.
	onMount(() => {
		// «Обновить из файла»: выбранное заменяет и ждущее подтверждения, как проверка ссылки.
		const handed = takeHanded();
		if (handed) void upload(handed);
		// После tick: до него окно ещё переезжает в <body>, а переезд сбрасывает прокрутку.
		if (handed || probing || pending) void tick().then(() => section?.scrollIntoView({ block: 'start' }));
	});
</script>

<ThirdPartyDropZone
	label={m.components_third_title()}
	enabled={canUpload}
	maxLabel={maxArchiveSize}
	ondropfile={(file) => void upload(file)}
	bind:element={section}
>
	<h3 class="kv-title">{m.components_third_title()}</h3>
	<p class="kv-desc">{m.components_third_desc()}</p>

	{#if uploader.uploading}
		<p class="loading" aria-live="polite">
			<LoadingSpinner size="sm" />
			<span>{m.components_third_uploading()}</span>
		</p>
		<div class="kv-actions">
			<Button variant="secondary" size="md" onclick={() => uploader.cancel(() => components.reload(), (e) => (request.error = e))}>
				{m.components_third_cancel()}
			</Button>
		</div>
	{:else if probing}
		<p class="loading">
			<LoadingSpinner size="sm" />
			<span>{components.progress ? progressText(components.progress) : m.components_third_probing()}</span>
		</p>
		<div class="kv-actions">
			<Button variant="secondary" size="md" disabled={request.busy} onclick={() => void send(cancelPending)}>
				{m.components_third_cancel()}
			</Button>
		</div>
	{:else if pending && catalog}
		<ThirdPartyPending
			{pending}
			list={components.list ?? []}
			{catalog}
			{title}
			busy={request.busy}
			operating={operation !== null}
			onconfirm={(p, s) => void confirm(p, s)}
			oncancel={() => void send(cancelPending)}
		/>
	{:else}
		{#each listed as e (e.name)}
			<div class="listed">
				<span class="name">{e.title[locale.current]}</span>
				<Button
					variant="secondary"
					size="md"
					ariaLabel={m.components_third_check_named({ name: e.title[locale.current] })}
					disabled={request.busy || operation !== null}
					onclick={() => void check(e.url)}>{m.common_check()}</Button
				>
				<p class="about">{e.description[locale.current]}</p>
				<p class="about">{m.components_third_author()}: {e.author}</p>
			</div>
		{/each}
		<form class="link" onsubmit={probe}>
			<div class="field">
				<Input
					type="url"
					label={m.components_third_url()}
					placeholder="https://"
					autocomplete="off"
					spellcheck={false}
					fullWidth
					disabled={request.busy}
					bind:value={url}
				/>
			</div>
			<Button type="submit" variant="secondary" size="md" loading={request.busy} disabled={!url || operation !== null}>
				{m.common_check()}
			</Button>
		</form>
		<ThirdPartyFilePick disabled={request.busy || operation !== null} maxLabel={maxArchiveSize} onpick={(file) => void upload(file)} />
		{#if failed && !request.error}
			<div class="error"><SaveError title={failed.title} {...refusal(failed.error, title, 'third')} /></div>
		{/if}
	{/if}
	{#if request.error}
		<div class="error"><SaveError title={m.failure_not_done()} {...refusal(request.error, title, errorAbout)} /></div>
	{/if}
</ThirdPartyDropZone>

<style>
	.listed {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: center;
		gap: 0 12px;
		padding: 10px 12px;
		border-bottom: 1px solid var(--color-border);
		font-size: 14px;
		overflow-wrap: anywhere;
	}

	.name {
		color: var(--color-text-primary);
	}

	.about {
		grid-column: 1 / -1;
		margin: 4px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.about:empty {
		display: none;
	}

	/* Подпись поля сидит на его рамке: вплотную к линии строки не ставить. */
	.listed + .link {
		margin-top: 20px;
	}

	.loading {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 14px 0 0;
		font-size: 14px;
	}

	.kv-actions {
		margin-top: 16px;
	}

	.link {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-end;
		gap: 10px;
		margin-top: 6px;
	}

	.field {
		flex: 1 1 240px;
		max-width: 480px;
	}

	/* Кнопка ниже поля: по его середине. */
	.link > :global(.btn) {
		margin-bottom: 4px;
	}

	.error {
		margin-top: 14px;
	}

	@media (max-width: 640px) {
		.field {
			max-width: none;
		}

		.link > :global(.btn) {
			flex: 1 1 100%;
		}

		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
