part of '../forkbase.dart';

/// A message in a chat thread.
class ChatMessage {
  final String id;
  final String threadId;
  final int seq;

  /// `user` or `assistant`.
  final String role;
  final String content;

  /// An assistant message's: `working`, `done`, `held` (its changes wait for review), `rejected`, `failed`,
  /// `expired`.
  final String status;
  final String? jobId;
  final String? runId;
  final String? error;
  final int createdAt;
  final int updatedAt;

  ChatMessage.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        threadId = _req(j, 'thread_id'),
        seq = _int(j, 'seq') ?? 0,
        role = _req(j, 'role'),
        content = _opt(j, 'content') ?? '',
        status = _req(j, 'status'),
        jobId = _opt(j, 'job_id'),
        runId = _opt(j, 'run_id'),
        error = _opt(j, 'error'),
        createdAt = _int(j, 'created_at') ?? 0,
        updatedAt = _int(j, 'updated_at') ?? 0;
}

/// A thread with a declared agent; [messages] when read one at a time.
class ChatThread {
  final String id;
  final String agent;
  final String userId;
  final String? title;
  final int createdAt;
  final int updatedAt;
  final List<ChatMessage>? messages;

  ChatThread.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        agent = _req(j, 'agent'),
        userId = _req(j, 'user_id'),
        title = _opt(j, 'title'),
        createdAt = _int(j, 'created_at') ?? 0,
        updatedAt = _int(j, 'updated_at') ?? 0,
        messages = j['messages'] is List ? [for (final m in _list(j, 'messages')) ChatMessage.fromJson(m)] : null;
}

/// The person's message and the agent's reply (`working` until the turn ends).
class ChatSent {
  final ChatMessage message;
  final ChatMessage reply;

  ChatSent.fromJson(Map<String, dynamic> j)
      : message = ChatMessage.fromJson(_req(j, 'message')),
        reply = ChatMessage.fromJson(_req(j, 'reply'));
}

/// One event of a streamed turn.
sealed class ChatEvent {
  const ChatEvent();
}

/// First: the person's message and the reply, `working`.
class ChatMessageEvent extends ChatEvent {
  final ChatSent sent;
  const ChatMessageEvent(this.sent);
}

/// What the model said at a step (a step's whole text).
class ChatTextEvent extends ChatEvent {
  final int step;
  final String text;
  const ChatTextEvent(this.step, this.text);
}

/// A tool it called.
class ChatToolEvent extends ChatEvent {
  final int step;
  final String name;
  final bool isError;
  const ChatToolEvent(this.step, this.name, this.isError);
}

/// Last: the reply as the turn left it (`done`, `held`, `failed`, ...).
class ChatDoneEvent extends ChatEvent {
  final ChatMessage reply;
  const ChatDoneEvent(this.reply);
}

/// An event this SDK doesn't know yet.
class ChatOtherEvent extends ChatEvent {
  final String name;
  final dynamic data;
  const ChatOtherEvent(this.name, this.data);
}

/// Whom a chat call is for.
sealed class ChatCaller {
  const ChatCaller();

  /// The signed-in person, by the client's `accessToken` (with the anon key).
  static const ChatCaller session = _Session();

  /// A person's access token (with the anon key).
  const factory ChatCaller.token(String token) = _Token;

  /// One of your people, by id (with the service key).
  const factory ChatCaller.userId(String userId) = _UserId;
}

class _Session extends ChatCaller {
  const _Session();
}

class _Token extends ChatCaller {
  final String token;
  const _Token(this.token);
}

class _UserId extends ChatCaller {
  final String userId;
  const _UserId(this.userId);
}

/// `/chat/v1`: threads with a declared agent whose file says `chat:`. Each turn runs as the person, held to their
/// rows, under the agent's merge policy.
class Chat {
  final Forkbase _c;
  Chat._(this._c);

  Future<_Auth> _auth(ChatCaller who) async => switch (who) {
        _Token(:final token) => _Auth(token, _c.key),
        _UserId() => _Auth(_c.key, _c.key),
        _Session() => _Auth((await _c._accessToken?.call()) ?? _c.key, _c.key),
      };

  String _path(String path, ChatCaller who) =>
      who is _UserId ? '$path${path.contains('?') ? '&' : '?'}user_id=${_enc(who.userId)}' : path;

  Map<String, Object?> _body(Map<String, Object?> body, ChatCaller who) => who is _UserId ? {...body, 'user_id': who.userId} : body;

  /// Starts a thread with a declared agent.
  Future<ChatThread> createThread(String agent, {String? title, ChatCaller caller = ChatCaller.session}) async => ChatThread.fromJson(
      await _c._map('POST', '/chat/v1/threads', body: _body(_object({'agent': agent, 'title': title}), caller), auth: await _auth(caller)));

  /// The person's threads, latest first.
  Future<List<ChatThread>> threads({String? agent, ChatCaller caller = ChatCaller.session}) async => [
        for (final t in _list(await _c._call('GET', _path('/chat/v1/threads${_query({'agent': agent})}', caller), auth: await _auth(caller)), 'threads'))
          ChatThread.fromJson(t)
      ];

  /// A thread with its messages.
  Future<ChatThread> thread(String id, {ChatCaller caller = ChatCaller.session}) async =>
      ChatThread.fromJson(await _c._map('GET', _path('/chat/v1/threads/${_enc(id)}', caller), auth: await _auth(caller)));

  /// Deletes a thread and its messages (its runs and jobs stay, as history).
  Future<void> deleteThread(String id, {ChatCaller caller = ChatCaller.session}) async =>
      await _c._call('DELETE', _path('/chat/v1/threads/${_enc(id)}', caller), auth: await _auth(caller));

  /// Sends a message and answers at once: the reply is `working`; read it from the thread later.
  Future<ChatSent> send(String threadId, String content, {ChatCaller caller = ChatCaller.session}) async => ChatSent.fromJson(await _c
      ._map('POST', '/chat/v1/threads/${_enc(threadId)}/messages', body: _body({'content': content}, caller), auth: await _auth(caller)));

  /// Sends a message and streams the turn: a [ChatMessageEvent], then [ChatTextEvent]s and [ChatToolEvent]s as the
  /// agent works, a [ChatDoneEvent] last.
  ///
  /// ```dart
  /// await for (final e in fb.chat.stream(threadId, 'Archive last year\'s notes')) {
  ///   if (e is ChatTextEvent) print(e.text);
  /// }
  /// ```
  Stream<ChatEvent> stream(String threadId, String content, {ChatCaller caller = ChatCaller.session}) =>
      _turn('POST', '/chat/v1/threads/${_enc(threadId)}/messages', _body({'content': content}, caller), caller);

  /// A reply's turn as a stream again (after a dropped connection).
  Stream<ChatEvent> resume(String threadId, String replyId, {ChatCaller caller = ChatCaller.session}) =>
      _turn('GET', _path('/chat/v1/threads/${_enc(threadId)}/messages/${_enc(replyId)}/stream', caller), null, caller);

  /// Sends a message, calls [onEvent] for each event of the turn, and answers the reply as the last event gave it.
  Future<ChatMessage?> sendStreaming(String threadId, String content, void Function(ChatEvent e) onEvent,
      {ChatCaller caller = ChatCaller.session}) async {
    ChatMessage? last;
    await for (final e in stream(threadId, content, caller: caller)) {
      onEvent(e);
      if (e is ChatDoneEvent) last = e.reply;
    }
    return last;
  }

  Stream<ChatEvent> _turn(String method, String path, Object? body, ChatCaller who) async* {
    final auth = await _auth(who);
    await for (final e in _c._events(method, path, body: body, auth: auth)) {
      yield _event(e);
      if (e.name == 'done') return;
    }
  }

  static ChatEvent _event(_SseEvent e) {
    final d = e.data is Map<String, dynamic> ? e.data as Map<String, dynamic> : const <String, dynamic>{};
    switch (e.name) {
      case 'message':
        return ChatMessageEvent(ChatSent.fromJson(d));
      case 'text':
        return ChatTextEvent(_int(d, 'step') ?? 0, _opt(d, 'text') ?? '');
      case 'tool':
        return ChatToolEvent(_int(d, 'step') ?? 0, _opt(d, 'name') ?? '', _opt(d, 'is_error') ?? false);
      case 'done':
        return ChatDoneEvent(ChatMessage.fromJson(d));
      case 'error':
        throw ForkbaseException(500, 'stream', (d['message'] ?? e.data).toString(), e.data);
      default:
        return ChatOtherEvent(e.name, e.data);
    }
  }
}
