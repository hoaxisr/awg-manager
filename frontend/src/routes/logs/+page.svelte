<script lang="ts">
	import { Journal } from '$lib/components/journal';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { m } from '$lib/i18n';
</script>

<PageContainer width="full">
	<PageHeader description={m.logs_desc()} />
	<Journal />
</PageContainer>
