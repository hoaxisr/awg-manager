<!-- Состояние строки и причина под ним. -->
<script lang="ts">
	import { StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { ReasonView } from '$lib/utils/reasonView';

	interface Props {
		/** Нет — состояние ещё узнаём. */
		dot?: StatusDotVariant;
		text: string;
		reason?: ReasonView;
	}

	let { dot, text, reason }: Props = $props();
</script>

<span class="status">{#if dot}<StatusDot variant={dot} />{:else}<i class="spinner" aria-hidden="true"></i>{/if}{text}</span>
{#if reason}
	<span class="reason">{reason.text}</span>
	{#if reason.raw}<details class="reason"><summary>{m.failure_details()}</summary>{reason.raw}</details>{/if}
{/if}

<style>
	.status {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		white-space: nowrap;
	}

	.spinner {
		flex: none;
		width: 12px;
		height: 12px;
	}

	.reason {
		display: block;
		max-width: 340px;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
		overflow-wrap: anywhere;
	}

	summary {
		cursor: pointer;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		.reason {
			max-width: none;
		}
	}
</style>
