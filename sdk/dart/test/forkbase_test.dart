import 'dart:convert';

import 'package:forkbase/forkbase.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:test/test.dart';

/// A server in a closure: records every request and answers what [handler] says.
class FakeServer {
  final List<http.Request> requests = [];
  final http.Response Function(http.Request r) handler;
  FakeServer(this.handler);

  Forkbase client({String key = 'service-key', AccessTokenProvider? accessToken}) => Forkbase('https://fb.test/', key,
      accessToken: accessToken,
      httpClient: MockClient((r) async {
        requests.add(r);
        return handler(r);
      }));
}

http.Response respondJson(int status, Object? body) =>
    http.Response(body is String ? body : jsonEncode(body), status, headers: {'content-type': 'application/json'});

dynamic body(http.Request r) => r.body.isEmpty ? null : jsonDecode(r.body);

const runJson = {
  'id': 'run_1',
  'status': 'open',
  'agent_id': 'ag_1',
  'intent': 'tidy',
  'token': 'fbr_abc',
  'database_url': 'postgres://w',
  'created_at': 1,
  'updated_at': 1,
  'expires_at': 2,
};

const message = {
  'id': 'm1', 'thread_id': 't1', 'seq': 1, 'role': 'user', 'content': 'hi', 'status': 'done', //
  'job_id': null, 'run_id': null, 'error': null, 'created_at': 1, 'updated_at': 1,
};
const reply = {
  'id': 'm2', 'thread_id': 't1', 'seq': 2, 'role': 'assistant', 'content': '', 'status': 'working', //
  'job_id': 'j', 'run_id': null, 'error': null, 'created_at': 1, 'updated_at': 1,
};

void main() {
  group('agents', () {
    test('starts a run and uses its token', () async {
      final f = FakeServer((r) => switch (r.url.path) {
            '/agents/v1/runs' => respondJson(201, runJson),
            '/agents/v1/runs/run_1/sql' => respondJson(200, {
                'results': [
                  {
                    'columns': ['id', 'n'],
                    'rows': [
                      [1, 'a'],
                      [2, 'b']
                    ]
                  }
                ]
              }),
            '/agents/v1/runs/run_1/propose' => respondJson(202, {'status': 'held', 'reasons': 'deletes 3 rows', 'version': 7}),
            _ => respondJson(404, {}),
          });
      final fb = f.client();
      final run = await fb.agents.run('tidy', const RunOptions(agent: 'bot', ttlSeconds: 60, actAs: 'user-jwt', tenant: (column: 'user_id', value: 'u1')));
      expect(run.id, 'run_1');
      expect(run.token, 'fbr_abc');
      expect(run.databaseUrl, 'postgres://w');
      final start = f.requests[0];
      expect(start.headers['authorization'], 'Bearer service-key');
      expect(start.headers['apikey'], 'service-key');
      expect(body(start), {
        'intent': 'tidy',
        'agent': 'bot',
        'ttl_seconds': 60,
        'act_as': {'user_token': 'user-jwt'},
        'tenant': {'column': 'user_id', 'value': 'u1'},
      });

      final res = await run.sql(r'select id, n from t where id > $1', [0]);
      expect(res.columns, ['id', 'n']);
      expect(res.records[1]['n'], 'b');
      expect(f.requests[1].headers['authorization'], 'Bearer fbr_abc');
      expect(f.requests[1].headers.containsKey('apikey'), isFalse, reason: 'fb tokens go without an apikey');

      final o = await run.propose();
      expect(o.isHeld, isTrue);
      expect(o.reasons, 'deletes 3 rows');
      expect(run.status, 'held');
    });

    test('a conflict is an outcome, not an error', () async {
      final f = FakeServer((r) => r.url.path.endsWith('/propose')
          ? respondJson(409, {
              'code': 'stale_reads',
              'message': 'rows changed',
              'conflicts': [
                {'key': 't/1'}
              ]
            })
          : respondJson(200, runJson));
      final run = await f.client().agents.get('run_1');
      final o = await run.propose();
      expect(o.isConflict, isTrue);
      expect(o.conflictCode, 'stale_reads');
      expect(o.raw['conflicts'][0]['key'], 't/1');
    });

    test('other failures throw the server\'s code and message', () async {
      final fb = FakeServer((_) => respondJson(403, {'code': 'forbidden', 'message': 'this needs the service key'})).client();
      await expectLater(
          fb.agents.approve('run_1'),
          throwsA(isA<ForkbaseException>()
              .having((e) => e.status, 'status', 403)
              .having((e) => e.code, 'code', 'forbidden')
              .having((e) => e.message, 'message', contains('this needs the service key'))));
    });

    test('withRun discards when the block throws, proposes when it returns', () async {
      final f = FakeServer((r) => r.url.path == '/agents/v1/runs' ? respondJson(201, runJson) : respondJson(200, {'status': 'merged', 'merged': 1}));
      final fb = f.client();
      await expectLater(fb.agents.withRun('x', (run) async => throw StateError('boom')), throwsStateError);
      expect(f.requests.last.url.path, '/agents/v1/runs/run_1/discard');
      final r = await fb.agents.withRun('y', (run) async => 42);
      expect(r.result, 42);
      expect(r.outcome.isMerged, isTrue);
      expect(f.requests.last.url.path, '/agents/v1/runs/run_1/propose');
    });

    test('lists and compares', () async {
      final f = FakeServer((r) => switch (r.url.path) {
            '/agents/v1/runs' => respondJson(200, {
                'runs': [runJson]
              }),
            '/agents/v1/compare' => respondJson(200, {'same': true}),
            _ => respondJson(404, {}),
          });
      final fb = f.client();
      final runs = await fb.agents.listRuns(status: 'held', limit: 5);
      expect(runs.single.intent, 'tidy');
      expect(f.requests[0].url.query, 'status=held&limit=5');
      await fb.agents.compare('r 1', 'r2', ignore: ['updated_at', 't.c']);
      expect(f.requests[1].url.toString(), 'https://fb.test/agents/v1/compare?a=r%201&b=r2&ignore=updated_at%2Ct.c');
    });
  });

  group('jobs', () {
    test('invokes and waits', () async {
      final f = FakeServer((_) => respondJson(200, {
            'id': 'job_1', 'function': 'welcome', 'version': 2, 'status': 'succeeded', 'payload': {'to': 'a@b.c'}, //
            'result': {'sent': true}, 'error': null, 'attempts': 1, 'max_attempts': 3, 'run_at': 10, 'source': 'api',
            'run': null, 'created_at': 1, 'updated_at': 2, 'finished_at': 3,
          }));
      final job = await f.client().jobs.invoke('welcome', payload: {'to': 'a@b.c'}, idempotencyKey: 'k1', wait: 30);
      expect(job.status, 'succeeded');
      expect(job.result['sent'], isTrue);
      final r = f.requests.single;
      expect(r.url.path, '/jobs/v1/functions/welcome/invoke');
      expect(r.url.query, 'wait=30');
      expect(body(r), {
        'payload': {'to': 'a@b.c'},
        'idempotency_key': 'k1'
      });
    });

    test('deploys with its settings', () async {
      final f = FakeServer((_) => respondJson(201, {'name': 'nightly', 'version': 1}));
      await f.client().jobs.deploy(const FunctionSpec('nightly',
          files: {'index.ts': 'export default () => 1'}, timeoutSeconds: 30, agent: 'bot', extra: {'http': 'public'}));
      expect(body(f.requests.single), {
        'name': 'nightly',
        'files': {'index.ts': 'export default () => 1'},
        'timeout_s': 30,
        'agent': 'bot',
        'http': 'public',
      });
    });
  });

  group('chat', () {
    test('uses the session\'s access token', () async {
      final f = FakeServer((_) => respondJson(201, {'id': 't1', 'agent': 'notes_helper', 'user_id': 'u1', 'title': null, 'created_at': 1, 'updated_at': 1}));
      final t = await f.client(key: 'anon-key', accessToken: () => 'user-jwt').chat.createThread('notes_helper');
      expect(t.userId, 'u1');
      final r = f.requests.single;
      expect(r.headers['authorization'], 'Bearer user-jwt');
      expect(r.headers['apikey'], 'anon-key');
      expect(body(r), {'agent': 'notes_helper'});
    });

    test('speaks for a user with the service key', () async {
      final f = FakeServer((r) => r.method == 'GET' ? respondJson(200, {'threads': []}) : respondJson(202, {'message': message, 'reply': reply}));
      final fb = f.client();
      await fb.chat.threads(agent: 'notes_helper', caller: const ChatCaller.userId('u 1'));
      expect(f.requests[0].url.query, 'agent=notes_helper&user_id=u%201');
      final sent = await fb.chat.send('t1', 'hi', caller: const ChatCaller.userId('u1'));
      expect(sent.reply.status, 'working');
      expect(body(f.requests[1]), {'content': 'hi', 'user_id': 'u1'});
      expect(f.requests[1].headers['authorization'], 'Bearer service-key');
    });

    test('streams a turn', () async {
      final done = {...reply, 'status': 'done'};
      final sse = 'event: message\ndata: ${jsonEncode({'message': message, 'reply': reply})}\n\n'
          ': keep-alive\n\n'
          'event: text\ndata: {"step":1,"text":"Archiving 3 notes."}\n\n'
          'event: tool\ndata: {"step":1,"name":"sql","is_error":false}\n\n'
          'event: done\ndata: ${jsonEncode(done)}\n\n';
      final f = FakeServer((_) => http.Response(sse, 200, headers: {'content-type': 'text/event-stream'}));
      final events = await f.client(key: 'anon', accessToken: () async => 'jwt').chat.stream('t1', 'archive').toList();
      expect(events, hasLength(4));
      expect(events[0], isA<ChatMessageEvent>());
      expect((events[1] as ChatTextEvent).text, 'Archiving 3 notes.');
      expect((events[2] as ChatToolEvent).name, 'sql');
      expect((events[3] as ChatDoneEvent).reply.status, 'done');
      expect(f.requests.single.headers['accept'], 'text/event-stream');
    });

    test('a stream error throws', () async {
      final f = FakeServer((_) => http.Response('event: error\ndata: {"message":"turn lost"}\n\n', 200));
      await expectLater(f.client().chat.stream('t1', 'x', caller: const ChatCaller.userId('u')).toList(),
          throwsA(isA<ForkbaseException>().having((e) => e.code, 'code', 'stream').having((e) => e.message, 'message', 'turn lost')));
    });

    test('a refused stream throws the server\'s error', () async {
      final f = FakeServer((_) => respondJson(409, {'code': 'busy', 'message': 'the last reply is still working'}));
      await expectLater(f.client().chat.stream('t1', 'x', caller: const ChatCaller.token('jwt')).toList(),
          throwsA(isA<ForkbaseException>().having((e) => e.status, 'status', 409).having((e) => e.code, 'code', 'busy')));
    });
  });

  group('memory', () {
    test('adds and searches with the client key, a run with its token', () async {
      final server = FakeServer((r) {
        if (r.url.path == '/agents/v1/runs') return respondJson(200, runJson);
        if (r.url.path == '/memory/v1/memories') {
          return respondJson(200, {
            'written': true,
            'suggestion': 'add',
            'near': [],
            'staged': r.headers['authorization'] == 'Bearer fbr_abc',
            'memory': {'id': 'm_1', 'content': 'x', 'scope': {'user_id': 'a'}, 'tags': ['t'], 'entities': [], 'importance': 0.5, 'status': 'active'},
          });
        }
        if (r.url.path == '/memory/v1/search') {
          return respondJson(200, {
            'memories': [
              {'id': 'm_1', 'content': 'x', 'scope': {'user_id': 'a'}, 'score': 0.03, 'signals': {'text_rank': 1}}
            ]
          });
        }
        if (r.url.path == '/memory/v1/profile') return respondJson(200, {'memories': []});
        return respondJson(404, {'code': 'not_found'});
      });
      final fb = server.client();
      final a = await fb.memory.add('x', const MemoryScope(userId: 'a'), tags: ['t'], importance: 0.5);
      expect(a.written, isTrue);
      expect(a.staged, isFalse);
      expect(a.memory!.tags, ['t']);
      expect(body(server.requests.last), {'content': 'x', 'scope': {'user_id': 'a'}, 'tags': ['t'], 'importance': 0.5});
      expect(server.requests.last.headers['apikey'], 'service-key');

      final hits = await fb.memory.search(const MemoryScope(userId: 'a'), query: 'x', k: 3, minImportance: 0.2);
      expect(hits.single.score, 0.03);
      expect(body(server.requests.last), {'query': 'x', 'scope': {'user_id': 'a'}, 'k': 3, 'min_importance': 0.2});

      await fb.memory.profile(const MemoryScope(userId: 'a', thread: 't 1'), limit: 5);
      expect(server.requests.last.url.query, 'user_id=a&thread=t%201&limit=5');

      final run = await fb.agents.run('remember');
      final s = await run.memory.add('x', const MemoryScope(userId: 'a'));
      expect(s.staged, isTrue);
      expect(server.requests.last.headers['authorization'], 'Bearer fbr_abc');
      expect(server.requests.last.headers['apikey'], isNull);
    });

    test('a run without its token can\'t use memory', () async {
      final server = FakeServer((r) => respondJson(200, {...runJson, 'token': null}));
      final run = await server.client().agents.get('run_1');
      expect(() => run.memory.search(const MemoryScope(userId: 'a'), query: 'x'), throwsStateError);
    });
  });

  group('vectors and evals', () {
    test('queries by text', () async {
      final f = FakeServer((_) => respondJson(200, {
            'items': [
              {'id': 'refunds', 'content': 'Refunds take 14 days.', 'metadata': {'team': 'billing'}, 'created_at': 1, 'distance': 0.12, 'similarity': 0.88}
            ],
            'metric': 'cosine'
          }));
      final items = await f.client().vectors.query('docs', text: 'how long?', k: 5, filter: {'team': 'billing'});
      expect(items.single.similarity, 0.88);
      expect(items.single.metadata['team'], 'billing');
      expect(body(f.requests.single), {
        'text': 'how long?',
        'k': 5,
        'filter': {'team': 'billing'}
      });
    });

    test('upserts and deletes', () async {
      final f = FakeServer((r) => r.method == 'DELETE'
          ? http.Response('', 204)
          : respondJson(200, {
              'ids': ['a', 'v_1'],
              'embedded': 1
            }));
      final fb = f.client();
      final up = await fb.vectors.upsert('docs', const [VectorItemInput(id: 'a', embedding: [0.1, 0.2]), VectorItemInput(content: 'hello')]);
      expect(up.ids, ['a', 'v_1']);
      expect(body(f.requests[0])['items'][0]['embedding'], [0.1, 0.2]);
      await fb.vectors.deleteCollection('docs');
      expect(f.requests[1].url.path, '/vectors/v1/collections/docs');
    });

    test('eval runs decode', () async {
      final f = FakeServer((_) => respondJson(200, {
            'id': 'er_1', 'suite': 'triage', 'function': 'triage', 'version': null, 'status': 'failed', 'total': 2, //
            'passed': 1, 'failed': 1, 'skipped': 0, 'cost_usd': 0.03, 'error': null, 'started_by': 'svc',
            'started_at': 1, 'ended_at': 2,
            'results': [
              {'idx': 0, 'name': 'small', 'status': 'passed', 'passed': 3, 'repeats': 3, 'failures': [], 'jobs': ['j'], //
                'runs': ['r'], 'cost_usd': 0.01, 'seconds': 4.1}
            ]
          }));
      final run = await f.client().evals.run('er_1');
      expect(run.failed, 1);
      expect(run.results!.single.seconds, 4.1);
    });

    test('a bad shape is a bad response', () async {
      final fb = FakeServer((_) => respondJson(200, {'nope': 1})).client();
      await expectLater(fb.vectors.collection('docs'), throwsA(isA<ForkbaseException>().having((e) => e.code, 'code', 'bad_response')));
    });
  });
}
