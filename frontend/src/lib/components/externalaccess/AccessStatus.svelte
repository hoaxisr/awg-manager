<!-- Состояние строки и причина под ним. -->
<script lang="ts">
	import { StatusDot, type StatusDotVariant } from '$lib/components/ui';

	interface Props {
		/** Нет — состояние ещё узнаём. */
		dot?: StatusDotVariant;
		text: string;
		reason?: string;
	}

	let { dot, text, reason }: Props = $props();
</script>

<span class="status">{#if dot}<StatusDot variant={dot} />{:else}<i class="spinner" aria-hidden="true"></i>{/if}{text}</span>
{#if reason}<span class="reason">{reason}</span>{/if}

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

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		.reason {
			max-width: none;
		}
	}
</style>
