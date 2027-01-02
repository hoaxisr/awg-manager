// Конфиг vitest для `npm run check:component`: готовые бандлы компонентов, а не тесты исходников.
import base from '../vite.config.ts';

export default async (env) => {
	const config = await base(env);
	return { ...config, test: { ...config.test, include: ['src/lib/modkit/bundles.check.ts'] } };
};
