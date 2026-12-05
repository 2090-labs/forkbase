part of '../forkbase.dart';

/// A vector collection.
class VectorCollection {
  final String name;
  final int dimension;

  /// `cosine`, `l2` or `inner_product`.
  final String metric;

  /// `connection/model` that embeds text, if any.
  final String? model;

  /// `vector` (pgvector) or `array` (`real[]`, searched without an index).
  final String storage;
  final bool indexed;
  final String table;

  /// How many items it holds (in lists).
  final int? items;
  final int? createdAt;
  final String? createdBy;

  VectorCollection.fromJson(Map<String, dynamic> j)
      : name = _req(j, 'name'),
        dimension = _int(j, 'dimension') ?? 0,
        metric = _req(j, 'metric'),
        model = _opt(j, 'model'),
        storage = _opt(j, 'storage') ?? 'vector',
        indexed = _opt(j, 'indexed') ?? false,
        table = _opt(j, 'table') ?? 'vectors.${j['name']}',
        items = _int(j, 'items'),
        createdAt = _int(j, 'created_at'),
        createdBy = _opt(j, 'created_by');
}

/// An item to add or replace: [content] is embedded by the collection's model when [embedding] is null.
class VectorItemInput {
  final String? id;
  final String? content;
  final Map<String, Object?>? metadata;
  final List<double>? embedding;

  const VectorItemInput({this.id, this.content, this.metadata, this.embedding});

  Map<String, Object?> toJson() => _object({'id': id, 'content': content, 'metadata': metadata, 'embedding': embedding});
}

/// An item; [distance] and [similarity] when it comes from a query.
class VectorItem {
  final String id;
  final String? content;
  final dynamic metadata;
  final int? createdAt;
  final List<double>? embedding;
  final double? distance;

  /// `cosine` and `inner_product` only.
  final double? similarity;

  VectorItem.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        content = _opt(j, 'content'),
        metadata = j['metadata'],
        createdAt = _int(j, 'created_at'),
        embedding = j['embedding'] is List ? [for (final x in j['embedding'] as List) (x as num).toDouble()] : null,
        distance = _double(j, 'distance'),
        similarity = _double(j, 'similarity');
}

/// `/vectors/v1` (service key; dashboard members read and query).
class Vectors {
  final Forkbase _c;
  Vectors._(this._c);

  /// Makes a collection; [model] (`connection/model`) embeds text sent without an embedding.
  Future<VectorCollection> createCollection(String name, int dimension, {String? metric, String? model}) async => VectorCollection.fromJson(
      await _c._map('POST', '/vectors/v1/collections', body: _object({'name': name, 'dimension': dimension, 'metric': metric, 'model': model})));

  /// Every collection, and whether the database has pgvector.
  Future<({List<VectorCollection> collections, bool pgvector})> collections() async {
    final v = await _c._map('GET', '/vectors/v1/collections');
    return (collections: [for (final c in _list(v, 'collections')) VectorCollection.fromJson(c)], pgvector: v['pgvector'] == true);
  }

  Future<VectorCollection> collection(String name) async => VectorCollection.fromJson(await _c._map('GET', '/vectors/v1/collections/${_enc(name)}'));

  /// Deletes a collection with all its items.
  Future<void> deleteCollection(String name) async => await _c._call('DELETE', '/vectors/v1/collections/${_enc(name)}');

  /// Adds items (up to 500 a call); an item with an id already there is replaced. Answers the ids and how many
  /// texts were embedded.
  Future<({List<String> ids, int embedded})> upsert(String collection, List<VectorItemInput> items) async {
    final v = await _c._map('POST', '/vectors/v1/collections/${_enc(collection)}/items', body: {'items': [for (final i in items) i.toJson()]});
    return (ids: [for (final id in (v['ids'] as List? ?? const [])) id.toString()], embedded: _int(v, 'embedded') ?? 0);
  }

  /// A page of items, newest first, and how many there are.
  Future<({List<VectorItem> items, int total})> items(String collection, {int? limit, int? offset, bool includeEmbedding = false}) async {
    final q = _query({'limit': limit, 'offset': offset, 'include': includeEmbedding ? 'embedding' : null});
    final v = await _c._map('GET', '/vectors/v1/collections/${_enc(collection)}/items$q');
    return (items: [for (final i in _list(v, 'items')) VectorItem.fromJson(i)], total: _int(v, 'total') ?? 0);
  }

  Future<VectorItem> item(String collection, String id) async =>
      VectorItem.fromJson(await _c._map('GET', '/vectors/v1/collections/${_enc(collection)}/items/${_enc(id)}'));

  Future<void> deleteItem(String collection, String id) async =>
      await _c._call('DELETE', '/vectors/v1/collections/${_enc(collection)}/items/${_enc(id)}');

  /// The [k] items nearest to a [text] or an [embedding] (give one), nearest first. [filter] is a JSON object their
  /// metadata must contain.
  Future<List<VectorItem>> query(String collection,
      {String? text, List<double>? embedding, int? k, Map<String, Object?>? filter, double? maxDistance, bool includeEmbedding = false}) async {
    if ((text == null) == (embedding == null)) throw ArgumentError('query: give text or embedding, one of them');
    final body = _object({
      'text': text,
      'embedding': embedding,
      'k': k,
      'filter': filter,
      'max_distance': maxDistance,
      'include_embedding': includeEmbedding ? true : null,
    });
    return [for (final i in _list(await _c._call('POST', '/vectors/v1/collections/${_enc(collection)}/query', body: body), 'items')) VectorItem.fromJson(i)];
  }
}
