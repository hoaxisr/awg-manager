<!-- Сторонний компонент: ссылка → что скачано → установка. Скачанное ядро держит до подтверждения. -->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { cancelPending, confirmThirdParty, probeThirdParty, type Pending } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, Input } from '$lib/components/ui';
	import { formatBytes } from '$lib/utils/format';
	import type { ComponentsState } from './componentsState.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { engineText, failures, progressText, refusal, rightText, thirdFailureTitle, titleOf } from './view';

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
	const engine = $derived(catalog && pending ? engineText(pending, components.list ?? [], catalog, locale.current) : null);
	const names = (all: string[]) => all.map(title).join(', ');
	const size = (bytes: number) => formatBytes(bytes, 1);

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

	async function confirm({ name, sha256 }: Pending): Promise<void> {
		const done = await send(async () => {
			await confirmThirdParty(sha256);
			updating = name;
		});
		if (done) onconfirmed();
	}

	let section: HTMLElement;
	// Окно открыли ради идущей загрузки или скачанного — а раздел внизу.
	onMount(() => {
		// После tick: до него окно ещё переезжает в <body>, а переезд сбрасывает прокрутку.
		if (probing || pending) void tick().then(() => section.scrollIntoView({ block: 'start' }));
	});
</script>

{#snippet row(label: string, value: string, mono = false)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value" class:kv-mono={mono}><span>{value}</span></span>
	</div>
{/snippet}

<section class="third" bind:this={section}>
	<h3 class="kv-title">{m.components_third_title()}</h3>
	<p class="kv-desc">{m.components_third_desc()}</p>

	{#if probing}
		<p class="loading">
			<LoadingSpinner size="sm" />
			<span>{components.progress ? progressText(components.progress) : m.components_third_probing()}</span>
		</p>
		<div class="kv-actions">
			<Button variant="secondary" size="md" disabled={request.busy} onclick={() => void send(cancelPending)}>
				{m.components_third_cancel()}
			</Button>
		</div>
	{:else if pending}
		<div class="kv-row">
			<span class="kv-label">{m.components_third_name()}</span>
			<span class="kv-value">
				<span>{pending.title[locale.current]}</span>
				<!-- Название выбирает автор, а установленное заменит именно имя. -->
				{#if pending.name !== pending.title[locale.current]}<span class="kv-muted">{pending.name}</span>{/if}
			</span>
		</div>
		{#if pending.author}{@render row(m.components_third_author(), pending.author)}{/if}
		<div class="kv-row">
			<span class="kv-label">{m.components_third_version()}</span>
			<span class="kv-value">
				<span>{pending.version}</span>
				{#if pending.installed && !pending.same}
					<span class="kv-muted">{m.components_third_version_installed({ version: pending.installed })}</span>
				{/if}
			</span>
		</div>
		{@render row(m.components_third_source(), pending.source, true)}
		{#if pending.installedSource}{@render row(m.components_third_installed_source(), pending.installedSource, true)}{/if}
		{@render row('SHA-256', pending.sha256, true)}
		{@render row(m.components_third_rights(), pending.capabilities.map(rightText).join(', ') || m.components_third_rights_none())}
		{#if pending.public.length}{@render row(m.components_third_public(), pending.public.join(', '), true)}{/if}
		{#if pending.requires.modules.length}{@render row(m.components_third_requires(), names(pending.requires.modules))}{/if}
		{#if engine}{@render row(m.components_third_engine(), engine)}{/if}
		{@render row(
			m.components_third_size(),
			m.components_third_size_value({ size: size(pending.size), unpacked: size(pending.unpackedSize) }),
		)}

		{#if pending.same}
			<p class="note">{m.components_third_same()}</p>
		{:else}
			{#if pending.missing.length}
				<p class="field-callout-warn">{m.components_third_missing({ names: names(pending.missing) })}</p>
			{/if}
			<p class="field-callout-warn">{m.components_third_warning()}</p>
		{/if}
		<div class="kv-actions">
			{#if !pending.same}
				<Button
					variant="primary"
					size="md"
					loading={request.busy}
					disabled={operation !== null}
					onclick={() => void confirm(pending)}>{m.components_third_install()}</Button
				>
			{/if}
			<Button variant="secondary" size="md" disabled={request.busy} onclick={() => void send(cancelPending)}>
				{m.components_third_cancel()}
			</Button>
		</div>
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
		{#if failed && !request.error}
			<div class="error"><SaveError title={failed.title} {...refusal(failed.error, title, 'third')} /></div>
		{/if}
	{/if}
	{#if request.error}
		<div class="error"><SaveError title={m.failure_not_done()} {...refusal(request.error, title)} /></div>
	{/if}
</section>

<style>
	/* Снизу вместе с отступом окна — как по бокам: футера у окна нет. */
	.third {
		margin-top: 32px;
		padding-bottom: 16px;
	}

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

	.note {
		margin: 12px 0 0;
		font-size: 14px;
	}

	.field-callout-warn {
		margin-top: 12px;
		font-size: 13px;
	}

	.kv-row {
		padding: 4px 0;
		overflow-wrap: anywhere;
	}

	/* Адреса и хеши — плотно по ширине, а не по дефисам. */
	.kv-mono {
		word-break: break-all;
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
		/* Подпись над значением: в колонке рядом адреса и хеш рвутся на четыре строки. */
		.kv-row {
			grid-template-columns: 1fr;
			gap: 2px;
			min-height: 0;
			padding: 6px 0;
		}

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
