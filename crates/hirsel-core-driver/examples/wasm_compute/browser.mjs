import {load} from './sdk/index.js';
import {fixtures, runFixtures} from './fixtures.mjs';

async function execute(digest, context) {
    const artifact = new URL('./sdk/compute.wasm', import.meta.url);
    const binary = await (await fetch(artifact)).arrayBuffer();
    const cases = fixtures(digest);
    return [
        {name: context + ' reused', results: await runFixtures(load, binary, cases, digest, false)},
        {name: context + ' independent', results: await runFixtures(load, binary, cases, digest, true)},
    ];
}

if (typeof document === 'undefined') {
    self.onmessage = async ({data}) => {
        try {
            self.postMessage({results: await execute(data, 'Worker')});
        } catch (error) {
            self.postMessage({error: String(error)});
        }
    };
} else {
    globalThis.runMatrix = async digest => {
        const page = await execute(digest, 'page');
        const worker = new Worker(import.meta.url, {type: 'module'});
        try {
            const arms = await new Promise((resolve, reject) => {
                worker.onmessage = ({data}) => data.error ? reject(new Error(data.error)) : resolve(data.results);
                worker.onerror = reject;
                worker.postMessage(digest);
            });
            return [...page, ...arms];
        } finally {
            worker.terminate();
        }
    };
}
