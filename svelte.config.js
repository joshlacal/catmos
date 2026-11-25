import adapter from '@sveltejs/adapter-static';

/** @type {import('@sveltejs/kit').Config} */
const config = {
	kit: {
		adapter: adapter({
			fallback: '200.html'
		}),
		alias: {
			'catbird-mls-web': '../catbird-mls-web/pkg/catbird_mls_web.js'
		},
		typescript: {
			config: (tsConfig) => {
				if (tsConfig.compilerOptions?.paths) {
					tsConfig.compilerOptions.paths['catbird-mls-web'] = [
						'../../catbird-mls-web/pkg/catbird_mls_web.d.ts'
					];
				}
				return tsConfig;
			}
		}
	}
};

export default config;
