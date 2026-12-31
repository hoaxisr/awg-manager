<!-- Что за сторонний компонент скачан: всё, по чему решают, ставить ли его. -->
<script lang="ts">
	import type { Pending } from '$lib/api/coreModules';
	import { locale, m } from '$lib/i18n';
	import { formatBytes } from '$lib/utils/format';
	import { rightText } from './view';

	interface Props {
		pending: Pending;
		title: (name: string) => string;
		/** Движок: кого заменит. */
		engine: string | null;
	}

	let { pending, title, engine }: Props = $props();

	const names = (all: string[]) => all.map(title).join(', ');
	const size = (bytes: number) => formatBytes(bytes, 1);
</script>

{#snippet row(label: string, value: string, mono = false)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value" class:kv-mono={mono}><span>{value}</span></span>
	</div>
{/snippet}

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
{#if pending.source}
	{@render row(m.components_third_source(), pending.source, true)}
{:else}
	{@render row(m.components_third_source(), m.components_third_source_file())}
{/if}
{#if pending.installedSource}{@render row(m.components_third_installed_source(), pending.installedSource, true)}{/if}
{@render row('SHA-256', pending.sha256, true)}
{@render row(m.components_third_rights(), pending.capabilities.map(rightText).join(', ') || m.components_third_rights_none())}
{#if pending.public.length}{@render row(m.components_third_public(), pending.public.join(', '), true)}{/if}
{#if pending.reads.length}{@render row(m.components_third_reads(), pending.reads.join(', '), true)}{/if}
{#if pending.shares.length}{@render row(m.components_third_shares(), pending.shares.join(', '), true)}{/if}
{#if pending.requires.modules.length}{@render row(m.components_third_requires(), names(pending.requires.modules))}{/if}
{#if engine}{@render row(m.components_third_engine(), engine)}{/if}
{@render row(
	m.components_third_size(),
	m.components_third_size_value({ size: size(pending.size), unpacked: size(pending.unpackedSize) }),
)}

<style>
	.kv-row {
		padding: 4px 0;
		overflow-wrap: anywhere;
	}

	/* Адреса и хеши — плотно по ширине, а не по дефисам. */
	.kv-mono {
		word-break: break-all;
	}

	@media (max-width: 640px) {
		/* Подпись над значением: в колонке рядом адреса и хеш рвутся на четыре строки. */
		.kv-row {
			grid-template-columns: 1fr;
			gap: 2px;
			min-height: 0;
			padding: 6px 0;
		}
	}
</style>
