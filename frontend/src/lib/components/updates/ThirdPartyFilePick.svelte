<!-- Выбор локального архива .tar.zst через штатный FileLink с подсказкой лимита. -->
<script lang="ts">
	import { FileLink } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { ARCHIVE_ACCEPT } from './thirdPartyUpload.svelte';

	interface Props {
		disabled: boolean;
		maxLabel: string;
		onpick: (file: File) => void;
	}

	let { disabled, maxLabel, onpick }: Props = $props();
</script>

<div class="file-pick">
	<FileLink
		variant="secondary"
		size="md"
		label={m.components_third_from_file()}
		accept={ARCHIVE_ACCEPT}
		{disabled}
		testId="third-party-file"
		{onpick}
	/>
	<p class="file-hint">{m.components_third_file_hint({ max: maxLabel })}</p>
</div>

<style>
	.file-pick {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
		margin-top: 14px;
	}

	.file-hint {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	@media (max-width: 640px) {
		.file-pick > :global(.btn) {
			flex: 1 1 100%;
		}
	}
</style>
