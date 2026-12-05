import {load} from './sdk/index.js';
import {fixtures, runFixtures, scopedLaw} from './fixtures.mjs';

async function execute({digest, docGolden}, context) {
    const artifact = new URL('./sdk/compute.wasm', import.meta.url);
    const binary = await (await fetch(artifact)).arrayBuffer();
    const cases = fixtures(digest, docGolden);
    return [
        {name: context + ' reused', results: await runFixtures(load, binary, cases, digest, false), scoped: await scopedLaw(load, binary)},
        {name: context + ' independent', results: await runFixtures(load, binary, cases, digest, true), scoped: await scopedLaw(load, binary)},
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
    globalThis.runMatrix = async data => {
        const page = await execute(data, 'page');
        const worker = new Worker(import.meta.url, {type: 'module'});
        try {
            const arms = await new Promise((resolve, reject) => {
                worker.onmessage = ({data}) => data.error ? reject(new Error(data.error)) : resolve(data.results);
                worker.onerror = reject;
                worker.postMessage(data);
            });
            return [...page, ...arms];
        } finally {
            worker.terminate();
        }
    };
}
