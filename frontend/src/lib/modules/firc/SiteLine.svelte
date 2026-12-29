<!-- Сайт, открывающийся обходом: значок сервиса (иначе буква), имя и протоколы. -->
<script lang="ts">
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { isIcon } from '$lib/components/ui/entityIcons';
	import { m } from '$lib/i18n';
	import type { Site } from './tunnelCards';

	let { site }: { site: Site } = $props();

	/** `www.youtube.com` → `youtube`. */
	const service = $derived(site.key.split('.').at(-2) ?? site.key);
</script>

<div class="line" data-site={site.key}>
	{#if isIcon(service)}
		<EntityIcon name={service} size={28} />
	{:else}
		<span class="letter" aria-hidden="true">{service.charAt(0).toUpperCase()}</span>
	{/if}
	<span class="name">{site.key}</span>
	{#each site.protos as proto (proto)}<span class="tag">{proto}</span>{/each}
	<small>{m.m_firc_site_opens()}</small>
</div>

<style>
	.line {
		display: flex;
		align-items: center;
		gap: 12px;
		min-height: 36px;
	}

	.letter {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		font-weight: 500;
	}

	.name {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.tag {
		padding: 1px 6px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		font-size: 11px;
		color: var(--color-text-muted);
	}

	small {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	@container proxy-card (max-width: 420px) {
		small {
			display: none;
		}
	}
</style>
