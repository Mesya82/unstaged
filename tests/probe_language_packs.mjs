import { spawn } from 'node:child_process';
import { readFileSync, realpathSync, readdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';

const windows = process.platform === 'win32';
const fixture = process.argv[2] && realpathSync.native(process.argv[2]);
const profile = process.argv[3] ?? 'all';
const trace = process.env.UNSTAGED_PROBE_TRACE === '1';
if (!fixture || !['all', 'dotnet', 'angular', 'typescript'].includes(profile)) {
  throw new Error('Usage: node tests/probe_language_packs.mjs FIXTURE [dotnet|angular|typescript]');
}

class Client {
  buffer = Buffer.alloc(0);
  requests = new Map();
  nextId = 0;
  stderr = '';

  constructor(command, args, root) {
    this.child = spawn(command, args, { cwd: root, windowsHide: true });
    this.child.stdout.on('data', chunk => this.receive(chunk));
    this.child.stderr.on('data', chunk => {
      this.stderr = (this.stderr + chunk).slice(-4096);
    });
    this.child.stdin.on('error', error => this.fail(error));
    this.child.on('error', error => this.fail(error));
    this.child.on('exit', (code, signal) =>
      this.fail(new Error(`Server stopped with ${code ?? signal}\n${this.stderr.trim()}`)));
  }

  fail(error) {
    this.error ??= error;
    for (const { reject } of this.requests.values()) reject(this.error);
    this.requests.clear();
  }

  receive(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    while (true) {
      const end = this.buffer.indexOf('\r\n\r\n');
      if (end < 0) return;
      const size = Number(this.buffer.subarray(0, end).toString().match(/Content-Length: (\d+)/i)?.[1]);
      if (!Number.isSafeInteger(size) || size > 5 * 1024 * 1024) {
        return this.fail(new Error('Invalid language server frame'));
      }
      if (this.buffer.length < end + 4 + size) return;
      const message = JSON.parse(this.buffer.subarray(end + 4, end + 4 + size).toString());
      this.buffer = this.buffer.subarray(end + 4 + size);
      if (trace && ['window/logMessage', 'window/showMessage', '$/progress'].includes(message.method)) {
        console.error(`${message.method} ${JSON.stringify(message.params).slice(0, 1000)}`);
      }
      if (message.method && Object.hasOwn(message, 'id')) {
        const result = message.method === 'workspace/configuration'
          ? message.params.items.map(() => null)
          : null;
        this.send({ id: message.id, result });
      } else if (this.requests.has(message.id)) {
        const { resolve, reject } = this.requests.get(message.id);
        this.requests.delete(message.id);
        if (message.error) reject(new Error(message.error.message));
        else resolve(message.result);
      }
    }
  }

  send(message) {
    const body = JSON.stringify({ jsonrpc: '2.0', ...message });
    this.child.stdin.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
  }

  async request(method, params, timeout = 30000) {
    if (this.error) throw this.error;
    const id = ++this.nextId;
    let timer;
    try {
      return await new Promise((resolve, reject) => {
        timer = setTimeout(() => reject(new Error(`Timed out during ${method}\n${this.stderr.trim()}`)), timeout);
        this.requests.set(id, { resolve, reject });
        this.send({ id, method, params });
      });
    } finally {
      clearTimeout(timer);
      this.requests.delete(id);
    }
  }

  async initialize(root) {
    const rootUri = pathToFileURL(root).href;
    await this.request('initialize', {
      processId: process.pid,
      rootUri,
      workspaceFolders: [{ uri: rootUri, name: 'unstaged-fixture' }],
      capabilities: {
        workspace: { configuration: true, workspaceFolders: true },
        textDocument: { definition: { linkSupport: true } },
        general: { positionEncodings: ['utf-16'] },
      },
    });
    this.send({ method: 'initialized', params: {} });
  }

  open(file, languageId) {
    this.send({ method: 'textDocument/didOpen', params: {
      textDocument: { uri: pathToFileURL(file).href, languageId, text: readFileSync(file, 'utf8'), version: 1 },
    } });
  }

  async close() {
    try {
      await this.request('shutdown', null, 2000);
      this.send({ method: 'exit' });
    } catch {
      this.child.kill();
    } finally {
      this.child.stdin.end();
    }
    if (this.child.exitCode === null && this.child.signalCode === null) {
      const timer = setTimeout(() => this.child.kill(), 2000);
      this.child.once('exit', () => clearTimeout(timer));
    }
  }
}

async function findDefinition(client, root, source, symbol, destination, timeout = 30000) {
  const text = readFileSync(join(root, source), 'utf8');
  const lines = text.split(/\r?\n/);
  const line = lines.findIndex(row => row.includes(symbol));
  if (line < 0) throw new Error(`Missing probe symbol ${symbol} in ${source}`);
  const start = performance.now();
  let lastLocation;
  do {
    const reply = await client.request('textDocument/definition', {
      textDocument: { uri: pathToFileURL(join(root, source)).href },
      position: { line, character: lines[line].indexOf(symbol) + 1 },
    });
    const locationText = JSON.stringify(reply);
    if (trace && lastLocation !== locationText) {
      console.error(`Definition reply ${locationText?.slice(0, 1000)}`);
      lastLocation = locationText;
    }
    const locations = Array.isArray(reply) ? reply : [reply];
    for (const location of locations) {
      if (!location) continue;
      const path = realpathSync.native(fileURLToPath(location.targetUri ?? location.uri));
      const targetLine = (location.targetSelectionRange ?? location.range).start.line;
      if (relative(root, path) === destination && readFileSync(path, 'utf8').split(/\r?\n/)[targetLine].includes(symbol)) {
        console.log(`${profileHost}: ${source}:${line + 1} -> ${destination}:${targetLine + 1} (${Math.round(performance.now() - start)} ms lookup)`);
        return true;
      }
    }
    await sleep(200);
  } while (performance.now() - start < timeout);
  return false;
}

const profileHost = windows ? 'Windows' : 'Linux';
function roslynExecutable() {
  if (process.env.UNSTAGED_ROSLYN_PATH) return process.env.UNSTAGED_ROSLYN_PATH;
  const tools = join(homedir(), '.dotnet', 'tools');
  if (!windows) return join(tools, 'roslyn-language-server');
  const store = join(tools, '.store', 'roslyn-language-server');
  const version = readdirSync(store).sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))[0];
  return join(store, version, 'roslyn-language-server.win-x64', version, 'tools', 'net10.0', 'win-x64', 'roslyn-language-server.exe');
}

function nodeModules() {
  if (process.env.UNSTAGED_LANGUAGE_NODE_MODULES) return process.env.UNSTAGED_LANGUAGE_NODE_MODULES;
  if (windows) return join(process.env.LOCALAPPDATA, 'Unstaged', 'tools', 'node', 'node_modules');
  const ngserver = realpathSync(join(homedir(), '.local', 'bin', 'ngserver'));
  return resolve(dirname(ngserver), '..', '..', '..');
}

async function probeDotnet() {
  const root = join(fixture, 'dotnet');
  const start = performance.now();
  const args = ['--stdio', '--autoLoadProjects', '--telemetryLevel', 'off'];
  if (trace) args.push('--logLevel', 'Information');
  const client = new Client(roslynExecutable(), args, root);
  try {
    await client.initialize(root);
    client.open(join(root, 'ReviewApp', 'ReviewMessage.cs'), 'csharp');
    if (!await findDefinition(client, root, join('ReviewApp', 'ReviewMessage.cs'), 'ExternalGreeting', join('ReviewLibrary', 'Greeting.cs'))) {
      throw new Error(`C# cross-project definition did not resolve\n${client.stderr.trim()}`);
    }
    console.log(`C# available in ${Math.round(performance.now() - start)} ms from spawn`);
  } finally {
    await client.close();
  }
}

async function probeAngular() {
  const root = join(fixture, 'angular');
  const modules = nodeModules();
  const ngserver = join(modules, '@angular', 'language-server', 'bin', 'ngserver');
  const start = performance.now();
  const client = new Client(process.execPath, [ngserver, '--stdio', '--tsProbeLocations', modules, '--ngProbeLocations', modules], root);
  const external = join('src', 'external.component.html');
  const component = join('src', 'external.component.ts');
  const inline = join('src', 'inline.component.ts');
  try {
    await client.initialize(root);
    client.open(join(root, external), 'html');
    const htmlOnly = await findDefinition(client, root, external, 'externalTitle', component, 2500);
    if (!htmlOnly) {
      client.open(join(root, component), 'typescript');
      if (!await findDefinition(client, root, external, 'externalTitle', component)) {
        throw new Error(`Angular external template definition did not resolve\n${client.stderr.trim()}`);
      }
    }
    console.log(`Angular external template available in ${Math.round(performance.now() - start)} ms (owning TypeScript opened: ${!htmlOnly})`);
    client.open(join(root, inline), 'typescript');
    if (!await findDefinition(client, root, inline, 'inlineTitle', inline)) {
      throw new Error(`Angular inline template definition did not resolve\n${client.stderr.trim()}`);
    }
  } finally {
    await client.close();
  }
}

async function probeTypescript() {
  const root = join(fixture, 'angular');
  const modules = nodeModules();
  const entrypoint = join(modules, 'typescript-language-server', 'lib', 'cli.mjs');
  const client = new Client(process.execPath, [entrypoint, '--stdio'], root);
  const component = join('src', 'external.component.ts');
  try {
    await client.initialize(root);
    client.open(join(root, component), 'typescript');
    if (!await findDefinition(client, root, component, 'reviewTitle()', join('src', 'title.ts'))) {
      throw new Error(`TypeScript alias definition did not resolve\n${client.stderr.trim()}`);
    }
  } finally {
    await client.close();
  }
}

if (profile === 'dotnet' || profile === 'all') await probeDotnet();
if (profile === 'angular' || profile === 'all') await probeAngular();
if (profile === 'typescript' || profile === 'all') await probeTypescript();
