// Against a running Forkbase: FORKBASE_URL and FORKBASE_SERVICE_KEY (the service_role key). Without them every test
// here is skipped, unless FORKBASE_E2E_REQUIRED=1, which fails instead. `tool/live.sh` starts a server and runs them.
import 'dart:io';

import 'package:forkbase/forkbase.dart';
import 'package:test/test.dart';

final _env = Platform.environment;
final _url = _env['FORKBASE_URL'] ?? '';
final _key = _env['FORKBASE_SERVICE_KEY'] ?? '';
final _required = _env['FORKBASE_E2E_REQUIRED'] == '1';
final Object _skip = (_url.isEmpty || _key.isEmpty) && !_required ? 'set FORKBASE_URL and FORKBASE_SERVICE_KEY' : false;

void main() {
  late Forkbase fb;
  final sfx = DateTime.now().microsecondsSinceEpoch.toRadixString(36);
  final table = 'sdk_dart_$sfx';
  final agent = 'sdk_dart_$sfx';

  setUpAll(() async {
    if (_skip != false) return;
    if (_url.isEmpty || _key.isEmpty) fail('FORKBASE_E2E_REQUIRED=1 needs FORKBASE_URL and FORKBASE_SERVICE_KEY');
    fb = Forkbase(_url, _key);
    await fb.request('POST', '/platform/v1/sql', {
      'query': "create table public.$table (id int primary key, n text); insert into public.$table values (1, 'a'), (2, 'b')"
    });
  });

  tearDownAll(() async {
    if (_skip != false) return;
    try {
      await fb.request('POST', '/platform/v1/sql', {'query': 'drop table if exists public.$table'});
      await fb.agents.disable(agent);
    } catch (_) {}
    fb.close();
  });

  test('agents: create, run, propose, review, undo', () async {
    final made = await fb.agents.create(agent);
    expect(made.token, startsWith('fba_'));
    expect((await fb.agents.list()).map((a) => a.name), contains(agent));

    // a run that merges
    final (:result, :outcome, :run) = await fb.agents.withRun('add c', (run) async {
      await run.sql('insert into public.$table values (3, \$1)', ['c']);
      return run.sql('select id, n from public.$table order by id');
    }, RunOptions(agent: agent, ttlSeconds: 600));
    expect(result.columns, ['id', 'n']);
    expect(result.records.map((r) => r['n']), ['a', 'b', 'c']);
    expect(outcome.isMerged, isTrue, reason: '${outcome.raw}');
    expect(run.token, startsWith('fbr_'));
    final ledger = await run.ledger();
    expect(ledger.run, run.id);
    expect(ledger.entries, isNotEmpty);
    expect(await run.snapshot(), isA<Map>());
    expect((await run.refresh()).status, 'merged');
    expect((await fb.agents.get(run.id)).status, 'merged');
    expect((await fb.agents.listRuns(limit: 20)).map((r) => r.id), contains(run.id));
    final events = await fb.agents.events(run: run.id);
    expect(events.map((e) => e.type), contains('run.merged'));

    // a delete is held by the default policy; a person approves it
    final held = await fb.agents.run('drop a', RunOptions(agent: agent));
    await held.sql('delete from public.$table where id = 1');
    final changes = await held.changes();
    expect(changes, isA<Map>());
    expect(await fb.agents.checkPolicy(held.id, name: 'forkbase_default'), containsPair('merges', false));
    final heldOutcome = await held.propose();
    expect(heldOutcome.isHeld, isTrue, reason: '${heldOutcome.raw}');
    expect(heldOutcome.reasons, isNotNull);
    await fb.agents.approve(held.id);
    expect((await fb.agents.get(held.id)).status, 'merged');

    // another held run, rejected
    final rejected = await fb.agents.run('drop b', RunOptions(agent: agent));
    await rejected.sql('delete from public.$table where id = 2');
    expect((await rejected.propose()).isHeld, isTrue);
    await fb.agents.reject(rejected.id, reason: 'not today');
    expect((await fb.agents.get(rejected.id)).status, 'rejected');

    // the first run is put back
    await fb.agents.undo(run.id);
    final left = await fb.request('POST', '/platform/v1/sql', {'query': 'select id from public.$table order by id'});
    expect((left['results'] as List).last['rows'], [
      ['2']
    ]);

    // the agent's own token: no apikey header, its own runs
    final asAgent = Forkbase(_url, made.token);
    final own = await asAgent.agents.run('look around');
    expect((await own.sql('select count(*) as n from public.$table')).records.single['n'], 1);
    await own.discard();
    expect((await fb.agents.get(own.id)).status, 'discarded');
    asAgent.close();

    // a failure is the server's code and status
    await expectLater(
        fb.agents.get('run_nope'), throwsA(isA<ForkbaseException>().having((e) => e.status, 'status', 404).having((e) => e.code, 'code', 'not_found')));

    final hook = await fb.agents.createWebhook('http://127.0.0.1:9/hook', ['run.*']);
    expect(hook.secret, isNotNull);
    expect((await fb.agents.webhooks()).map((w) => w.id), contains(hook.id));
    await fb.agents.deleteWebhook(hook.id);
    expect(await fb.agents.policies(), containsPair('default', isA<String>()));
    expect(await fb.agents.spend(days: 2), containsPair('agents', isA<List>()));
  }, skip: _skip);

  test('jobs: deploy, invoke, read', () async {
    final name = 'sdk_dart_fn_$sfx';
    expect(await fb.jobs.runtimes(), isA<Map>());
    await fb.jobs.deploy(FunctionSpec(name, runtime: 'node', source: 'export default async function (p) { return { double: p.n * 2 } }'));
    try {
      expect((await fb.jobs.functions()).map((f) => f['name']), contains(name));
      final job = await fb.jobs.invoke(name, payload: {'n': 21}, wait: 60);
      expect(job.status, 'succeeded', reason: '${job.raw}');
      expect(job.result, {'double': 42});
      expect(job.function, name);
      expect((await fb.jobs.get(job.id)).status, 'succeeded');
      expect((await fb.jobs.list(function: name)).map((j) => j.id), contains(job.id));
    } finally {
      await fb.jobs.deleteFunction(name);
    }
  }, skip: _skip);

  test('vectors: collection, upsert, query', () async {
    final name = 'sdk_dart_$sfx';
    final made = await fb.vectors.createCollection(name, 3);
    expect(made.dimension, 3);
    try {
      expect((await fb.vectors.collections()).collections.map((c) => c.name), contains(name));
      final up = await fb.vectors.upsert(name, const [
        VectorItemInput(id: 'x', content: 'east', embedding: [1, 0, 0], metadata: {'side': 'e'}),
        VectorItemInput(id: 'y', content: 'north', embedding: [0, 1, 0], metadata: {'side': 'n'}),
      ]);
      expect(up.ids, ['x', 'y']);
      final page = await fb.vectors.items(name);
      expect(page.total, 2);
      expect((await fb.vectors.item(name, 'x')).content, 'east');
      final near = await fb.vectors.query(name, embedding: [0.9, 0.1, 0], k: 1);
      expect(near.single.id, 'x');
      expect(near.single.distance, isNotNull);
      await fb.vectors.deleteItem(name, 'y');
      expect((await fb.vectors.items(name)).total, 1);
    } finally {
      await fb.vectors.deleteCollection(name);
    }
  }, skip: _skip);

  test('memory: add, search, correct, forget, a run\'s staged writes', () async {
    final user = 'sdk_dart_$sfx';
    final scope = MemoryScope(userId: user, thread: 't1');
    final added = await fb.memory.add('$user is vegetarian', scope, kind: 'preference', tags: ['food'], importance: 0.8);
    expect(added.written, isTrue);
    final id = added.memory!.id;
    try {
      final hits = await fb.memory.search(MemoryScope(userId: user), query: 'vegetarian');
      expect(hits.first.id, id);
      expect(hits.first.score, isNotNull);
      expect((await fb.memory.profile(MemoryScope(userId: user))).map((m) => m.id), contains(id));
      final changed = await fb.memory.update(id, content: '$user is vegan');
      expect(changed!.content, '$user is vegan');
      await fb.memory.forget(id, reason: 'test');
      expect((await fb.memory.get(id)).status, 'forgotten');
      await fb.memory.restore(id, version: 1);
      expect((await fb.memory.get(id)).content, '$user is vegetarian');
      final versions = await fb.memory.history(id);
      expect(versions.map((v) => v.op), containsAll(['added', 'updated', 'forgotten', 'restored']));
      expect((await fb.memory.list(scope: MemoryScope(userId: user))).memories, isNotEmpty);

      // a run's add is staged: it sees it, main doesn't, until it merges
      await fb.agents.create('${agent}_mem');
      final run = await fb.agents.run('remember', RunOptions(agent: '${agent}_mem', ttlSeconds: 600));
      final staged = await run.memory.add('$user likes tea', MemoryScope(userId: user));
      expect(staged.staged, isTrue);
      expect((await run.memory.search(MemoryScope(userId: user), query: 'tea')).map((m) => m.content), contains('$user likes tea'));
      expect(await fb.memory.search(MemoryScope(userId: user), query: 'tea'), isEmpty);
      expect((await run.propose()).isMerged, isTrue);
      expect((await fb.memory.search(MemoryScope(userId: user), query: 'tea')).map((m) => m.content), contains('$user likes tea'));
    } finally {
      await fb.memory.eraseUser(user);
      try {
        await fb.agents.disable('${agent}_mem');
      } catch (_) {}
    }
  }, skip: _skip);

  test('evals and gateway list', () async {
    expect(await fb.evals.suites(), isA<List<EvalSuite>>());
    expect(await fb.evals.runs(limit: 5), isA<List<EvalRun>>());
    expect(await fb.gateway.connections(), isA<List>());
    expect(await fb.gateway.actions(limit: 5), isA<List>());
  }, skip: _skip);
}
