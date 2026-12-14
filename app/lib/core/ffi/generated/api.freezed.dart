// GENERATED CODE - DO NOT MODIFY BY HAND
// coverage:ignore-file
// ignore_for_file: type=lint
// ignore_for_file: unused_element, deprecated_member_use, deprecated_member_use_from_same_package, use_function_type_syntax_for_parameters, unnecessary_const, avoid_init_to_null, invalid_override_different_default_values_named, prefer_expression_function_bodies, annotate_overrides, invalid_annotation_target, unnecessary_question_mark

part of 'api.dart';

// **************************************************************************
// FreezedGenerator
// **************************************************************************

// dart format off
T _$identity<T>(T value) => value;
/// @nodoc
mixin _$FfiBatchOcrStreamEvent {





@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchOcrStreamEvent);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'FfiBatchOcrStreamEvent()';
}


}

/// @nodoc
class $FfiBatchOcrStreamEventCopyWith<$Res>  {
$FfiBatchOcrStreamEventCopyWith(FfiBatchOcrStreamEvent _, $Res Function(FfiBatchOcrStreamEvent) __);
}


/// Adds pattern-matching-related methods to [FfiBatchOcrStreamEvent].
extension FfiBatchOcrStreamEventPatterns on FfiBatchOcrStreamEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( FfiBatchOcrStreamEvent_Started value)?  started,TResult Function( FfiBatchOcrStreamEvent_DocCompleted value)?  docCompleted,TResult Function( FfiBatchOcrStreamEvent_Finished value)?  finished,required TResult orElse(),}){
final _that = this;
switch (_that) {
case FfiBatchOcrStreamEvent_Started() when started != null:
return started(_that);case FfiBatchOcrStreamEvent_DocCompleted() when docCompleted != null:
return docCompleted(_that);case FfiBatchOcrStreamEvent_Finished() when finished != null:
return finished(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( FfiBatchOcrStreamEvent_Started value)  started,required TResult Function( FfiBatchOcrStreamEvent_DocCompleted value)  docCompleted,required TResult Function( FfiBatchOcrStreamEvent_Finished value)  finished,}){
final _that = this;
switch (_that) {
case FfiBatchOcrStreamEvent_Started():
return started(_that);case FfiBatchOcrStreamEvent_DocCompleted():
return docCompleted(_that);case FfiBatchOcrStreamEvent_Finished():
return finished(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( FfiBatchOcrStreamEvent_Started value)?  started,TResult? Function( FfiBatchOcrStreamEvent_DocCompleted value)?  docCompleted,TResult? Function( FfiBatchOcrStreamEvent_Finished value)?  finished,}){
final _that = this;
switch (_that) {
case FfiBatchOcrStreamEvent_Started() when started != null:
return started(_that);case FfiBatchOcrStreamEvent_DocCompleted() when docCompleted != null:
return docCompleted(_that);case FfiBatchOcrStreamEvent_Finished() when finished != null:
return finished(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( String jobId,  int totalDocs,  String engineId)?  started,TResult Function( String jobId,  int completed,  int totalDocs,  String docId,  String docTitle,  bool succeeded,  int processedPages,  int skippedPages,  int failedPages,  int indexedPageCount,  String? errorMessage)?  docCompleted,TResult Function( FfiBatchOcrSummary summary)?  finished,required TResult orElse(),}) {final _that = this;
switch (_that) {
case FfiBatchOcrStreamEvent_Started() when started != null:
return started(_that.jobId,_that.totalDocs,_that.engineId);case FfiBatchOcrStreamEvent_DocCompleted() when docCompleted != null:
return docCompleted(_that.jobId,_that.completed,_that.totalDocs,_that.docId,_that.docTitle,_that.succeeded,_that.processedPages,_that.skippedPages,_that.failedPages,_that.indexedPageCount,_that.errorMessage);case FfiBatchOcrStreamEvent_Finished() when finished != null:
return finished(_that.summary);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( String jobId,  int totalDocs,  String engineId)  started,required TResult Function( String jobId,  int completed,  int totalDocs,  String docId,  String docTitle,  bool succeeded,  int processedPages,  int skippedPages,  int failedPages,  int indexedPageCount,  String? errorMessage)  docCompleted,required TResult Function( FfiBatchOcrSummary summary)  finished,}) {final _that = this;
switch (_that) {
case FfiBatchOcrStreamEvent_Started():
return started(_that.jobId,_that.totalDocs,_that.engineId);case FfiBatchOcrStreamEvent_DocCompleted():
return docCompleted(_that.jobId,_that.completed,_that.totalDocs,_that.docId,_that.docTitle,_that.succeeded,_that.processedPages,_that.skippedPages,_that.failedPages,_that.indexedPageCount,_that.errorMessage);case FfiBatchOcrStreamEvent_Finished():
return finished(_that.summary);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( String jobId,  int totalDocs,  String engineId)?  started,TResult? Function( String jobId,  int completed,  int totalDocs,  String docId,  String docTitle,  bool succeeded,  int processedPages,  int skippedPages,  int failedPages,  int indexedPageCount,  String? errorMessage)?  docCompleted,TResult? Function( FfiBatchOcrSummary summary)?  finished,}) {final _that = this;
switch (_that) {
case FfiBatchOcrStreamEvent_Started() when started != null:
return started(_that.jobId,_that.totalDocs,_that.engineId);case FfiBatchOcrStreamEvent_DocCompleted() when docCompleted != null:
return docCompleted(_that.jobId,_that.completed,_that.totalDocs,_that.docId,_that.docTitle,_that.succeeded,_that.processedPages,_that.skippedPages,_that.failedPages,_that.indexedPageCount,_that.errorMessage);case FfiBatchOcrStreamEvent_Finished() when finished != null:
return finished(_that.summary);case _:
  return null;

}
}

}

/// @nodoc


class FfiBatchOcrStreamEvent_Started extends FfiBatchOcrStreamEvent {
  const FfiBatchOcrStreamEvent_Started({required this.jobId, required this.totalDocs, required this.engineId}): super._();
  

/// Batch queue job identifier.
 final  String jobId;
/// Total queued document count.
 final  int totalDocs;
/// Active local OCR engine identifier.
 final  String engineId;

/// Create a copy of FfiBatchOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchOcrStreamEvent_StartedCopyWith<FfiBatchOcrStreamEvent_Started> get copyWith => _$FfiBatchOcrStreamEvent_StartedCopyWithImpl<FfiBatchOcrStreamEvent_Started>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchOcrStreamEvent_Started&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.totalDocs, totalDocs) || other.totalDocs == totalDocs)&&(identical(other.engineId, engineId) || other.engineId == engineId));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,totalDocs,engineId);

@override
String toString() {
  return 'FfiBatchOcrStreamEvent.started(jobId: $jobId, totalDocs: $totalDocs, engineId: $engineId)';
}


}

/// @nodoc
abstract mixin class $FfiBatchOcrStreamEvent_StartedCopyWith<$Res> implements $FfiBatchOcrStreamEventCopyWith<$Res> {
  factory $FfiBatchOcrStreamEvent_StartedCopyWith(FfiBatchOcrStreamEvent_Started value, $Res Function(FfiBatchOcrStreamEvent_Started) _then) = _$FfiBatchOcrStreamEvent_StartedCopyWithImpl;
@useResult
$Res call({
 String jobId, int totalDocs, String engineId
});




}
/// @nodoc
class _$FfiBatchOcrStreamEvent_StartedCopyWithImpl<$Res>
    implements $FfiBatchOcrStreamEvent_StartedCopyWith<$Res> {
  _$FfiBatchOcrStreamEvent_StartedCopyWithImpl(this._self, this._then);

  final FfiBatchOcrStreamEvent_Started _self;
  final $Res Function(FfiBatchOcrStreamEvent_Started) _then;

/// Create a copy of FfiBatchOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? totalDocs = null,Object? engineId = null,}) {
  return _then(FfiBatchOcrStreamEvent_Started(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,totalDocs: null == totalDocs ? _self.totalDocs : totalDocs // ignore: cast_nullable_to_non_nullable
as int,engineId: null == engineId ? _self.engineId : engineId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class FfiBatchOcrStreamEvent_DocCompleted extends FfiBatchOcrStreamEvent {
  const FfiBatchOcrStreamEvent_DocCompleted({required this.jobId, required this.completed, required this.totalDocs, required this.docId, required this.docTitle, required this.succeeded, required this.processedPages, required this.skippedPages, required this.failedPages, required this.indexedPageCount, this.errorMessage}): super._();
  

/// Batch queue job identifier.
 final  String jobId;
/// Completed documents so far (`1..=total_docs`).
 final  int completed;
/// Total queued documents.
 final  int totalDocs;
/// Processed document ID.
 final  String docId;
/// Document display title.
 final  String docTitle;
/// Whether this document succeeded cleanly.
 final  bool succeeded;
/// Pages OCR'd cleanly inside this document.
 final  int processedPages;
/// Pages skipped due to embedded digital text.
 final  int skippedPages;
/// Pages failed inside this document.
 final  int failedPages;
/// Current workspace FTS5 indexed page count.
 final  int indexedPageCount;
/// Optional redacted error description when `succeeded == false`.
 final  String? errorMessage;

/// Create a copy of FfiBatchOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchOcrStreamEvent_DocCompletedCopyWith<FfiBatchOcrStreamEvent_DocCompleted> get copyWith => _$FfiBatchOcrStreamEvent_DocCompletedCopyWithImpl<FfiBatchOcrStreamEvent_DocCompleted>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchOcrStreamEvent_DocCompleted&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.totalDocs, totalDocs) || other.totalDocs == totalDocs)&&(identical(other.docId, docId) || other.docId == docId)&&(identical(other.docTitle, docTitle) || other.docTitle == docTitle)&&(identical(other.succeeded, succeeded) || other.succeeded == succeeded)&&(identical(other.processedPages, processedPages) || other.processedPages == processedPages)&&(identical(other.skippedPages, skippedPages) || other.skippedPages == skippedPages)&&(identical(other.failedPages, failedPages) || other.failedPages == failedPages)&&(identical(other.indexedPageCount, indexedPageCount) || other.indexedPageCount == indexedPageCount)&&(identical(other.errorMessage, errorMessage) || other.errorMessage == errorMessage));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,totalDocs,docId,docTitle,succeeded,processedPages,skippedPages,failedPages,indexedPageCount,errorMessage);

@override
String toString() {
  return 'FfiBatchOcrStreamEvent.docCompleted(jobId: $jobId, completed: $completed, totalDocs: $totalDocs, docId: $docId, docTitle: $docTitle, succeeded: $succeeded, processedPages: $processedPages, skippedPages: $skippedPages, failedPages: $failedPages, indexedPageCount: $indexedPageCount, errorMessage: $errorMessage)';
}


}

/// @nodoc
abstract mixin class $FfiBatchOcrStreamEvent_DocCompletedCopyWith<$Res> implements $FfiBatchOcrStreamEventCopyWith<$Res> {
  factory $FfiBatchOcrStreamEvent_DocCompletedCopyWith(FfiBatchOcrStreamEvent_DocCompleted value, $Res Function(FfiBatchOcrStreamEvent_DocCompleted) _then) = _$FfiBatchOcrStreamEvent_DocCompletedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int totalDocs, String docId, String docTitle, bool succeeded, int processedPages, int skippedPages, int failedPages, int indexedPageCount, String? errorMessage
});




}
/// @nodoc
class _$FfiBatchOcrStreamEvent_DocCompletedCopyWithImpl<$Res>
    implements $FfiBatchOcrStreamEvent_DocCompletedCopyWith<$Res> {
  _$FfiBatchOcrStreamEvent_DocCompletedCopyWithImpl(this._self, this._then);

  final FfiBatchOcrStreamEvent_DocCompleted _self;
  final $Res Function(FfiBatchOcrStreamEvent_DocCompleted) _then;

/// Create a copy of FfiBatchOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? totalDocs = null,Object? docId = null,Object? docTitle = null,Object? succeeded = null,Object? processedPages = null,Object? skippedPages = null,Object? failedPages = null,Object? indexedPageCount = null,Object? errorMessage = freezed,}) {
  return _then(FfiBatchOcrStreamEvent_DocCompleted(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,totalDocs: null == totalDocs ? _self.totalDocs : totalDocs // ignore: cast_nullable_to_non_nullable
as int,docId: null == docId ? _self.docId : docId // ignore: cast_nullable_to_non_nullable
as String,docTitle: null == docTitle ? _self.docTitle : docTitle // ignore: cast_nullable_to_non_nullable
as String,succeeded: null == succeeded ? _self.succeeded : succeeded // ignore: cast_nullable_to_non_nullable
as bool,processedPages: null == processedPages ? _self.processedPages : processedPages // ignore: cast_nullable_to_non_nullable
as int,skippedPages: null == skippedPages ? _self.skippedPages : skippedPages // ignore: cast_nullable_to_non_nullable
as int,failedPages: null == failedPages ? _self.failedPages : failedPages // ignore: cast_nullable_to_non_nullable
as int,indexedPageCount: null == indexedPageCount ? _self.indexedPageCount : indexedPageCount // ignore: cast_nullable_to_non_nullable
as int,errorMessage: freezed == errorMessage ? _self.errorMessage : errorMessage // ignore: cast_nullable_to_non_nullable
as String?,
  ));
}


}

/// @nodoc


class FfiBatchOcrStreamEvent_Finished extends FfiBatchOcrStreamEvent {
  const FfiBatchOcrStreamEvent_Finished({required this.summary}): super._();
  

/// Terminal multi-document summary.
 final  FfiBatchOcrSummary summary;

/// Create a copy of FfiBatchOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchOcrStreamEvent_FinishedCopyWith<FfiBatchOcrStreamEvent_Finished> get copyWith => _$FfiBatchOcrStreamEvent_FinishedCopyWithImpl<FfiBatchOcrStreamEvent_Finished>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchOcrStreamEvent_Finished&&(identical(other.summary, summary) || other.summary == summary));
}


@override
int get hashCode => Object.hash(runtimeType,summary);

@override
String toString() {
  return 'FfiBatchOcrStreamEvent.finished(summary: $summary)';
}


}

/// @nodoc
abstract mixin class $FfiBatchOcrStreamEvent_FinishedCopyWith<$Res> implements $FfiBatchOcrStreamEventCopyWith<$Res> {
  factory $FfiBatchOcrStreamEvent_FinishedCopyWith(FfiBatchOcrStreamEvent_Finished value, $Res Function(FfiBatchOcrStreamEvent_Finished) _then) = _$FfiBatchOcrStreamEvent_FinishedCopyWithImpl;
@useResult
$Res call({
 FfiBatchOcrSummary summary
});




}
/// @nodoc
class _$FfiBatchOcrStreamEvent_FinishedCopyWithImpl<$Res>
    implements $FfiBatchOcrStreamEvent_FinishedCopyWith<$Res> {
  _$FfiBatchOcrStreamEvent_FinishedCopyWithImpl(this._self, this._then);

  final FfiBatchOcrStreamEvent_Finished _self;
  final $Res Function(FfiBatchOcrStreamEvent_Finished) _then;

/// Create a copy of FfiBatchOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? summary = null,}) {
  return _then(FfiBatchOcrStreamEvent_Finished(
summary: null == summary ? _self.summary : summary // ignore: cast_nullable_to_non_nullable
as FfiBatchOcrSummary,
  ));
}


}

/// @nodoc
mixin _$FfiBatchStreamEvent {





@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchStreamEvent);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'FfiBatchStreamEvent()';
}


}

/// @nodoc
class $FfiBatchStreamEventCopyWith<$Res>  {
$FfiBatchStreamEventCopyWith(FfiBatchStreamEvent _, $Res Function(FfiBatchStreamEvent) __);
}


/// Adds pattern-matching-related methods to [FfiBatchStreamEvent].
extension FfiBatchStreamEventPatterns on FfiBatchStreamEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( FfiBatchStreamEvent_Started value)?  started,TResult Function( FfiBatchStreamEvent_ItemCompleted value)?  itemCompleted,TResult Function( FfiBatchStreamEvent_Paused value)?  paused,TResult Function( FfiBatchStreamEvent_Resumed value)?  resumed,TResult Function( FfiBatchStreamEvent_Finished value)?  finished,required TResult orElse(),}){
final _that = this;
switch (_that) {
case FfiBatchStreamEvent_Started() when started != null:
return started(_that);case FfiBatchStreamEvent_ItemCompleted() when itemCompleted != null:
return itemCompleted(_that);case FfiBatchStreamEvent_Paused() when paused != null:
return paused(_that);case FfiBatchStreamEvent_Resumed() when resumed != null:
return resumed(_that);case FfiBatchStreamEvent_Finished() when finished != null:
return finished(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( FfiBatchStreamEvent_Started value)  started,required TResult Function( FfiBatchStreamEvent_ItemCompleted value)  itemCompleted,required TResult Function( FfiBatchStreamEvent_Paused value)  paused,required TResult Function( FfiBatchStreamEvent_Resumed value)  resumed,required TResult Function( FfiBatchStreamEvent_Finished value)  finished,}){
final _that = this;
switch (_that) {
case FfiBatchStreamEvent_Started():
return started(_that);case FfiBatchStreamEvent_ItemCompleted():
return itemCompleted(_that);case FfiBatchStreamEvent_Paused():
return paused(_that);case FfiBatchStreamEvent_Resumed():
return resumed(_that);case FfiBatchStreamEvent_Finished():
return finished(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( FfiBatchStreamEvent_Started value)?  started,TResult? Function( FfiBatchStreamEvent_ItemCompleted value)?  itemCompleted,TResult? Function( FfiBatchStreamEvent_Paused value)?  paused,TResult? Function( FfiBatchStreamEvent_Resumed value)?  resumed,TResult? Function( FfiBatchStreamEvent_Finished value)?  finished,}){
final _that = this;
switch (_that) {
case FfiBatchStreamEvent_Started() when started != null:
return started(_that);case FfiBatchStreamEvent_ItemCompleted() when itemCompleted != null:
return itemCompleted(_that);case FfiBatchStreamEvent_Paused() when paused != null:
return paused(_that);case FfiBatchStreamEvent_Resumed() when resumed != null:
return resumed(_that);case FfiBatchStreamEvent_Finished() when finished != null:
return finished(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( String jobId,  int total,  int effectiveWorkers)?  started,TResult Function( String jobId,  int completed,  int total,  FfiBatchImageOutcome outcome)?  itemCompleted,TResult Function( String jobId,  int completed,  int total)?  paused,TResult Function( String jobId,  int completed,  int total)?  resumed,TResult Function( FfiBatchRestorationSummary summary)?  finished,required TResult orElse(),}) {final _that = this;
switch (_that) {
case FfiBatchStreamEvent_Started() when started != null:
return started(_that.jobId,_that.total,_that.effectiveWorkers);case FfiBatchStreamEvent_ItemCompleted() when itemCompleted != null:
return itemCompleted(_that.jobId,_that.completed,_that.total,_that.outcome);case FfiBatchStreamEvent_Paused() when paused != null:
return paused(_that.jobId,_that.completed,_that.total);case FfiBatchStreamEvent_Resumed() when resumed != null:
return resumed(_that.jobId,_that.completed,_that.total);case FfiBatchStreamEvent_Finished() when finished != null:
return finished(_that.summary);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( String jobId,  int total,  int effectiveWorkers)  started,required TResult Function( String jobId,  int completed,  int total,  FfiBatchImageOutcome outcome)  itemCompleted,required TResult Function( String jobId,  int completed,  int total)  paused,required TResult Function( String jobId,  int completed,  int total)  resumed,required TResult Function( FfiBatchRestorationSummary summary)  finished,}) {final _that = this;
switch (_that) {
case FfiBatchStreamEvent_Started():
return started(_that.jobId,_that.total,_that.effectiveWorkers);case FfiBatchStreamEvent_ItemCompleted():
return itemCompleted(_that.jobId,_that.completed,_that.total,_that.outcome);case FfiBatchStreamEvent_Paused():
return paused(_that.jobId,_that.completed,_that.total);case FfiBatchStreamEvent_Resumed():
return resumed(_that.jobId,_that.completed,_that.total);case FfiBatchStreamEvent_Finished():
return finished(_that.summary);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( String jobId,  int total,  int effectiveWorkers)?  started,TResult? Function( String jobId,  int completed,  int total,  FfiBatchImageOutcome outcome)?  itemCompleted,TResult? Function( String jobId,  int completed,  int total)?  paused,TResult? Function( String jobId,  int completed,  int total)?  resumed,TResult? Function( FfiBatchRestorationSummary summary)?  finished,}) {final _that = this;
switch (_that) {
case FfiBatchStreamEvent_Started() when started != null:
return started(_that.jobId,_that.total,_that.effectiveWorkers);case FfiBatchStreamEvent_ItemCompleted() when itemCompleted != null:
return itemCompleted(_that.jobId,_that.completed,_that.total,_that.outcome);case FfiBatchStreamEvent_Paused() when paused != null:
return paused(_that.jobId,_that.completed,_that.total);case FfiBatchStreamEvent_Resumed() when resumed != null:
return resumed(_that.jobId,_that.completed,_that.total);case FfiBatchStreamEvent_Finished() when finished != null:
return finished(_that.summary);case _:
  return null;

}
}

}

/// @nodoc


class FfiBatchStreamEvent_Started extends FfiBatchStreamEvent {
  const FfiBatchStreamEvent_Started({required this.jobId, required this.total, required this.effectiveWorkers}): super._();
  

/// Unique job identifier.
 final  String jobId;
/// Total queued items in this batch.
 final  int total;
/// Bounded worker thread count allocated for execution.
 final  int effectiveWorkers;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchStreamEvent_StartedCopyWith<FfiBatchStreamEvent_Started> get copyWith => _$FfiBatchStreamEvent_StartedCopyWithImpl<FfiBatchStreamEvent_Started>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchStreamEvent_Started&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.total, total) || other.total == total)&&(identical(other.effectiveWorkers, effectiveWorkers) || other.effectiveWorkers == effectiveWorkers));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,total,effectiveWorkers);

@override
String toString() {
  return 'FfiBatchStreamEvent.started(jobId: $jobId, total: $total, effectiveWorkers: $effectiveWorkers)';
}


}

/// @nodoc
abstract mixin class $FfiBatchStreamEvent_StartedCopyWith<$Res> implements $FfiBatchStreamEventCopyWith<$Res> {
  factory $FfiBatchStreamEvent_StartedCopyWith(FfiBatchStreamEvent_Started value, $Res Function(FfiBatchStreamEvent_Started) _then) = _$FfiBatchStreamEvent_StartedCopyWithImpl;
@useResult
$Res call({
 String jobId, int total, int effectiveWorkers
});




}
/// @nodoc
class _$FfiBatchStreamEvent_StartedCopyWithImpl<$Res>
    implements $FfiBatchStreamEvent_StartedCopyWith<$Res> {
  _$FfiBatchStreamEvent_StartedCopyWithImpl(this._self, this._then);

  final FfiBatchStreamEvent_Started _self;
  final $Res Function(FfiBatchStreamEvent_Started) _then;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? total = null,Object? effectiveWorkers = null,}) {
  return _then(FfiBatchStreamEvent_Started(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,total: null == total ? _self.total : total // ignore: cast_nullable_to_non_nullable
as int,effectiveWorkers: null == effectiveWorkers ? _self.effectiveWorkers : effectiveWorkers // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class FfiBatchStreamEvent_ItemCompleted extends FfiBatchStreamEvent {
  const FfiBatchStreamEvent_ItemCompleted({required this.jobId, required this.completed, required this.total, required this.outcome}): super._();
  

/// Unique job identifier.
 final  String jobId;
/// Number of items finished so far.
 final  int completed;
/// Total items in the batch.
 final  int total;
/// Per-item execution result and quality metrics.
 final  FfiBatchImageOutcome outcome;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchStreamEvent_ItemCompletedCopyWith<FfiBatchStreamEvent_ItemCompleted> get copyWith => _$FfiBatchStreamEvent_ItemCompletedCopyWithImpl<FfiBatchStreamEvent_ItemCompleted>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchStreamEvent_ItemCompleted&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.total, total) || other.total == total)&&(identical(other.outcome, outcome) || other.outcome == outcome));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,total,outcome);

@override
String toString() {
  return 'FfiBatchStreamEvent.itemCompleted(jobId: $jobId, completed: $completed, total: $total, outcome: $outcome)';
}


}

/// @nodoc
abstract mixin class $FfiBatchStreamEvent_ItemCompletedCopyWith<$Res> implements $FfiBatchStreamEventCopyWith<$Res> {
  factory $FfiBatchStreamEvent_ItemCompletedCopyWith(FfiBatchStreamEvent_ItemCompleted value, $Res Function(FfiBatchStreamEvent_ItemCompleted) _then) = _$FfiBatchStreamEvent_ItemCompletedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int total, FfiBatchImageOutcome outcome
});




}
/// @nodoc
class _$FfiBatchStreamEvent_ItemCompletedCopyWithImpl<$Res>
    implements $FfiBatchStreamEvent_ItemCompletedCopyWith<$Res> {
  _$FfiBatchStreamEvent_ItemCompletedCopyWithImpl(this._self, this._then);

  final FfiBatchStreamEvent_ItemCompleted _self;
  final $Res Function(FfiBatchStreamEvent_ItemCompleted) _then;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? total = null,Object? outcome = null,}) {
  return _then(FfiBatchStreamEvent_ItemCompleted(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,total: null == total ? _self.total : total // ignore: cast_nullable_to_non_nullable
as int,outcome: null == outcome ? _self.outcome : outcome // ignore: cast_nullable_to_non_nullable
as FfiBatchImageOutcome,
  ));
}


}

/// @nodoc


class FfiBatchStreamEvent_Paused extends FfiBatchStreamEvent {
  const FfiBatchStreamEvent_Paused({required this.jobId, required this.completed, required this.total}): super._();
  

/// Unique job identifier.
 final  String jobId;
/// Completed item count when paused.
 final  int completed;
/// Total items in the batch.
 final  int total;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchStreamEvent_PausedCopyWith<FfiBatchStreamEvent_Paused> get copyWith => _$FfiBatchStreamEvent_PausedCopyWithImpl<FfiBatchStreamEvent_Paused>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchStreamEvent_Paused&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.total, total) || other.total == total));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,total);

@override
String toString() {
  return 'FfiBatchStreamEvent.paused(jobId: $jobId, completed: $completed, total: $total)';
}


}

/// @nodoc
abstract mixin class $FfiBatchStreamEvent_PausedCopyWith<$Res> implements $FfiBatchStreamEventCopyWith<$Res> {
  factory $FfiBatchStreamEvent_PausedCopyWith(FfiBatchStreamEvent_Paused value, $Res Function(FfiBatchStreamEvent_Paused) _then) = _$FfiBatchStreamEvent_PausedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int total
});




}
/// @nodoc
class _$FfiBatchStreamEvent_PausedCopyWithImpl<$Res>
    implements $FfiBatchStreamEvent_PausedCopyWith<$Res> {
  _$FfiBatchStreamEvent_PausedCopyWithImpl(this._self, this._then);

  final FfiBatchStreamEvent_Paused _self;
  final $Res Function(FfiBatchStreamEvent_Paused) _then;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? total = null,}) {
  return _then(FfiBatchStreamEvent_Paused(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,total: null == total ? _self.total : total // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class FfiBatchStreamEvent_Resumed extends FfiBatchStreamEvent {
  const FfiBatchStreamEvent_Resumed({required this.jobId, required this.completed, required this.total}): super._();
  

/// Unique job identifier.
 final  String jobId;
/// Completed item count upon resume.
 final  int completed;
/// Total items in the batch.
 final  int total;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchStreamEvent_ResumedCopyWith<FfiBatchStreamEvent_Resumed> get copyWith => _$FfiBatchStreamEvent_ResumedCopyWithImpl<FfiBatchStreamEvent_Resumed>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchStreamEvent_Resumed&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.total, total) || other.total == total));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,total);

@override
String toString() {
  return 'FfiBatchStreamEvent.resumed(jobId: $jobId, completed: $completed, total: $total)';
}


}

/// @nodoc
abstract mixin class $FfiBatchStreamEvent_ResumedCopyWith<$Res> implements $FfiBatchStreamEventCopyWith<$Res> {
  factory $FfiBatchStreamEvent_ResumedCopyWith(FfiBatchStreamEvent_Resumed value, $Res Function(FfiBatchStreamEvent_Resumed) _then) = _$FfiBatchStreamEvent_ResumedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int total
});




}
/// @nodoc
class _$FfiBatchStreamEvent_ResumedCopyWithImpl<$Res>
    implements $FfiBatchStreamEvent_ResumedCopyWith<$Res> {
  _$FfiBatchStreamEvent_ResumedCopyWithImpl(this._self, this._then);

  final FfiBatchStreamEvent_Resumed _self;
  final $Res Function(FfiBatchStreamEvent_Resumed) _then;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? total = null,}) {
  return _then(FfiBatchStreamEvent_Resumed(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,total: null == total ? _self.total : total // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class FfiBatchStreamEvent_Finished extends FfiBatchStreamEvent {
  const FfiBatchStreamEvent_Finished({required this.summary}): super._();
  

/// Aggregate ordered outcomes and timing summary.
 final  FfiBatchRestorationSummary summary;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiBatchStreamEvent_FinishedCopyWith<FfiBatchStreamEvent_Finished> get copyWith => _$FfiBatchStreamEvent_FinishedCopyWithImpl<FfiBatchStreamEvent_Finished>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiBatchStreamEvent_Finished&&(identical(other.summary, summary) || other.summary == summary));
}


@override
int get hashCode => Object.hash(runtimeType,summary);

@override
String toString() {
  return 'FfiBatchStreamEvent.finished(summary: $summary)';
}


}

/// @nodoc
abstract mixin class $FfiBatchStreamEvent_FinishedCopyWith<$Res> implements $FfiBatchStreamEventCopyWith<$Res> {
  factory $FfiBatchStreamEvent_FinishedCopyWith(FfiBatchStreamEvent_Finished value, $Res Function(FfiBatchStreamEvent_Finished) _then) = _$FfiBatchStreamEvent_FinishedCopyWithImpl;
@useResult
$Res call({
 FfiBatchRestorationSummary summary
});




}
/// @nodoc
class _$FfiBatchStreamEvent_FinishedCopyWithImpl<$Res>
    implements $FfiBatchStreamEvent_FinishedCopyWith<$Res> {
  _$FfiBatchStreamEvent_FinishedCopyWithImpl(this._self, this._then);

  final FfiBatchStreamEvent_Finished _self;
  final $Res Function(FfiBatchStreamEvent_Finished) _then;

/// Create a copy of FfiBatchStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? summary = null,}) {
  return _then(FfiBatchStreamEvent_Finished(
summary: null == summary ? _self.summary : summary // ignore: cast_nullable_to_non_nullable
as FfiBatchRestorationSummary,
  ));
}


}

/// @nodoc
mixin _$FfiJobEvent {

/// Job identifier.
 String get jobId;
/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiJobEventCopyWith<FfiJobEvent> get copyWith => _$FfiJobEventCopyWithImpl<FfiJobEvent>(this as FfiJobEvent, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiJobEvent&&(identical(other.jobId, jobId) || other.jobId == jobId));
}


@override
int get hashCode => Object.hash(runtimeType,jobId);

@override
String toString() {
  return 'FfiJobEvent(jobId: $jobId)';
}


}

/// @nodoc
abstract mixin class $FfiJobEventCopyWith<$Res>  {
  factory $FfiJobEventCopyWith(FfiJobEvent value, $Res Function(FfiJobEvent) _then) = _$FfiJobEventCopyWithImpl;
@useResult
$Res call({
 String jobId
});




}
/// @nodoc
class _$FfiJobEventCopyWithImpl<$Res>
    implements $FfiJobEventCopyWith<$Res> {
  _$FfiJobEventCopyWithImpl(this._self, this._then);

  final FfiJobEvent _self;
  final $Res Function(FfiJobEvent) _then;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') @override $Res call({Object? jobId = null,}) {
  return _then(_self.copyWith(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}

}


/// Adds pattern-matching-related methods to [FfiJobEvent].
extension FfiJobEventPatterns on FfiJobEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( FfiJobEvent_Started value)?  started,TResult Function( FfiJobEvent_Progress value)?  progress,TResult Function( FfiJobEvent_Completed value)?  completed,TResult Function( FfiJobEvent_Cancelled value)?  cancelled,required TResult orElse(),}){
final _that = this;
switch (_that) {
case FfiJobEvent_Started() when started != null:
return started(_that);case FfiJobEvent_Progress() when progress != null:
return progress(_that);case FfiJobEvent_Completed() when completed != null:
return completed(_that);case FfiJobEvent_Cancelled() when cancelled != null:
return cancelled(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( FfiJobEvent_Started value)  started,required TResult Function( FfiJobEvent_Progress value)  progress,required TResult Function( FfiJobEvent_Completed value)  completed,required TResult Function( FfiJobEvent_Cancelled value)  cancelled,}){
final _that = this;
switch (_that) {
case FfiJobEvent_Started():
return started(_that);case FfiJobEvent_Progress():
return progress(_that);case FfiJobEvent_Completed():
return completed(_that);case FfiJobEvent_Cancelled():
return cancelled(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( FfiJobEvent_Started value)?  started,TResult? Function( FfiJobEvent_Progress value)?  progress,TResult? Function( FfiJobEvent_Completed value)?  completed,TResult? Function( FfiJobEvent_Cancelled value)?  cancelled,}){
final _that = this;
switch (_that) {
case FfiJobEvent_Started() when started != null:
return started(_that);case FfiJobEvent_Progress() when progress != null:
return progress(_that);case FfiJobEvent_Completed() when completed != null:
return completed(_that);case FfiJobEvent_Cancelled() when cancelled != null:
return cancelled(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( String jobId,  int totalSteps)?  started,TResult Function( String jobId,  int completedSteps,  int totalSteps,  String stageLabel)?  progress,TResult Function( String jobId,  String outputRef)?  completed,TResult Function( String jobId)?  cancelled,required TResult orElse(),}) {final _that = this;
switch (_that) {
case FfiJobEvent_Started() when started != null:
return started(_that.jobId,_that.totalSteps);case FfiJobEvent_Progress() when progress != null:
return progress(_that.jobId,_that.completedSteps,_that.totalSteps,_that.stageLabel);case FfiJobEvent_Completed() when completed != null:
return completed(_that.jobId,_that.outputRef);case FfiJobEvent_Cancelled() when cancelled != null:
return cancelled(_that.jobId);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( String jobId,  int totalSteps)  started,required TResult Function( String jobId,  int completedSteps,  int totalSteps,  String stageLabel)  progress,required TResult Function( String jobId,  String outputRef)  completed,required TResult Function( String jobId)  cancelled,}) {final _that = this;
switch (_that) {
case FfiJobEvent_Started():
return started(_that.jobId,_that.totalSteps);case FfiJobEvent_Progress():
return progress(_that.jobId,_that.completedSteps,_that.totalSteps,_that.stageLabel);case FfiJobEvent_Completed():
return completed(_that.jobId,_that.outputRef);case FfiJobEvent_Cancelled():
return cancelled(_that.jobId);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( String jobId,  int totalSteps)?  started,TResult? Function( String jobId,  int completedSteps,  int totalSteps,  String stageLabel)?  progress,TResult? Function( String jobId,  String outputRef)?  completed,TResult? Function( String jobId)?  cancelled,}) {final _that = this;
switch (_that) {
case FfiJobEvent_Started() when started != null:
return started(_that.jobId,_that.totalSteps);case FfiJobEvent_Progress() when progress != null:
return progress(_that.jobId,_that.completedSteps,_that.totalSteps,_that.stageLabel);case FfiJobEvent_Completed() when completed != null:
return completed(_that.jobId,_that.outputRef);case FfiJobEvent_Cancelled() when cancelled != null:
return cancelled(_that.jobId);case _:
  return null;

}
}

}

/// @nodoc


class FfiJobEvent_Started extends FfiJobEvent {
  const FfiJobEvent_Started({required this.jobId, required this.totalSteps}): super._();
  

/// Job identifier.
@override final  String jobId;
/// Planned step count.
 final  int totalSteps;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiJobEvent_StartedCopyWith<FfiJobEvent_Started> get copyWith => _$FfiJobEvent_StartedCopyWithImpl<FfiJobEvent_Started>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiJobEvent_Started&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.totalSteps, totalSteps) || other.totalSteps == totalSteps));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,totalSteps);

@override
String toString() {
  return 'FfiJobEvent.started(jobId: $jobId, totalSteps: $totalSteps)';
}


}

/// @nodoc
abstract mixin class $FfiJobEvent_StartedCopyWith<$Res> implements $FfiJobEventCopyWith<$Res> {
  factory $FfiJobEvent_StartedCopyWith(FfiJobEvent_Started value, $Res Function(FfiJobEvent_Started) _then) = _$FfiJobEvent_StartedCopyWithImpl;
@override @useResult
$Res call({
 String jobId, int totalSteps
});




}
/// @nodoc
class _$FfiJobEvent_StartedCopyWithImpl<$Res>
    implements $FfiJobEvent_StartedCopyWith<$Res> {
  _$FfiJobEvent_StartedCopyWithImpl(this._self, this._then);

  final FfiJobEvent_Started _self;
  final $Res Function(FfiJobEvent_Started) _then;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? totalSteps = null,}) {
  return _then(FfiJobEvent_Started(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,totalSteps: null == totalSteps ? _self.totalSteps : totalSteps // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class FfiJobEvent_Progress extends FfiJobEvent {
  const FfiJobEvent_Progress({required this.jobId, required this.completedSteps, required this.totalSteps, required this.stageLabel}): super._();
  

/// Job identifier.
@override final  String jobId;
/// Completed steps.
 final  int completedSteps;
/// Total steps.
 final  int totalSteps;
/// Redacted stage label.
 final  String stageLabel;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiJobEvent_ProgressCopyWith<FfiJobEvent_Progress> get copyWith => _$FfiJobEvent_ProgressCopyWithImpl<FfiJobEvent_Progress>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiJobEvent_Progress&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completedSteps, completedSteps) || other.completedSteps == completedSteps)&&(identical(other.totalSteps, totalSteps) || other.totalSteps == totalSteps)&&(identical(other.stageLabel, stageLabel) || other.stageLabel == stageLabel));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completedSteps,totalSteps,stageLabel);

@override
String toString() {
  return 'FfiJobEvent.progress(jobId: $jobId, completedSteps: $completedSteps, totalSteps: $totalSteps, stageLabel: $stageLabel)';
}


}

/// @nodoc
abstract mixin class $FfiJobEvent_ProgressCopyWith<$Res> implements $FfiJobEventCopyWith<$Res> {
  factory $FfiJobEvent_ProgressCopyWith(FfiJobEvent_Progress value, $Res Function(FfiJobEvent_Progress) _then) = _$FfiJobEvent_ProgressCopyWithImpl;
@override @useResult
$Res call({
 String jobId, int completedSteps, int totalSteps, String stageLabel
});




}
/// @nodoc
class _$FfiJobEvent_ProgressCopyWithImpl<$Res>
    implements $FfiJobEvent_ProgressCopyWith<$Res> {
  _$FfiJobEvent_ProgressCopyWithImpl(this._self, this._then);

  final FfiJobEvent_Progress _self;
  final $Res Function(FfiJobEvent_Progress) _then;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completedSteps = null,Object? totalSteps = null,Object? stageLabel = null,}) {
  return _then(FfiJobEvent_Progress(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completedSteps: null == completedSteps ? _self.completedSteps : completedSteps // ignore: cast_nullable_to_non_nullable
as int,totalSteps: null == totalSteps ? _self.totalSteps : totalSteps // ignore: cast_nullable_to_non_nullable
as int,stageLabel: null == stageLabel ? _self.stageLabel : stageLabel // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class FfiJobEvent_Completed extends FfiJobEvent {
  const FfiJobEvent_Completed({required this.jobId, required this.outputRef}): super._();
  

/// Job identifier.
@override final  String jobId;
/// Opaque local output reference.
 final  String outputRef;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiJobEvent_CompletedCopyWith<FfiJobEvent_Completed> get copyWith => _$FfiJobEvent_CompletedCopyWithImpl<FfiJobEvent_Completed>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiJobEvent_Completed&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.outputRef, outputRef) || other.outputRef == outputRef));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,outputRef);

@override
String toString() {
  return 'FfiJobEvent.completed(jobId: $jobId, outputRef: $outputRef)';
}


}

/// @nodoc
abstract mixin class $FfiJobEvent_CompletedCopyWith<$Res> implements $FfiJobEventCopyWith<$Res> {
  factory $FfiJobEvent_CompletedCopyWith(FfiJobEvent_Completed value, $Res Function(FfiJobEvent_Completed) _then) = _$FfiJobEvent_CompletedCopyWithImpl;
@override @useResult
$Res call({
 String jobId, String outputRef
});




}
/// @nodoc
class _$FfiJobEvent_CompletedCopyWithImpl<$Res>
    implements $FfiJobEvent_CompletedCopyWith<$Res> {
  _$FfiJobEvent_CompletedCopyWithImpl(this._self, this._then);

  final FfiJobEvent_Completed _self;
  final $Res Function(FfiJobEvent_Completed) _then;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? outputRef = null,}) {
  return _then(FfiJobEvent_Completed(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,outputRef: null == outputRef ? _self.outputRef : outputRef // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class FfiJobEvent_Cancelled extends FfiJobEvent {
  const FfiJobEvent_Cancelled({required this.jobId}): super._();
  

/// Job identifier.
@override final  String jobId;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiJobEvent_CancelledCopyWith<FfiJobEvent_Cancelled> get copyWith => _$FfiJobEvent_CancelledCopyWithImpl<FfiJobEvent_Cancelled>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiJobEvent_Cancelled&&(identical(other.jobId, jobId) || other.jobId == jobId));
}


@override
int get hashCode => Object.hash(runtimeType,jobId);

@override
String toString() {
  return 'FfiJobEvent.cancelled(jobId: $jobId)';
}


}

/// @nodoc
abstract mixin class $FfiJobEvent_CancelledCopyWith<$Res> implements $FfiJobEventCopyWith<$Res> {
  factory $FfiJobEvent_CancelledCopyWith(FfiJobEvent_Cancelled value, $Res Function(FfiJobEvent_Cancelled) _then) = _$FfiJobEvent_CancelledCopyWithImpl;
@override @useResult
$Res call({
 String jobId
});




}
/// @nodoc
class _$FfiJobEvent_CancelledCopyWithImpl<$Res>
    implements $FfiJobEvent_CancelledCopyWith<$Res> {
  _$FfiJobEvent_CancelledCopyWithImpl(this._self, this._then);

  final FfiJobEvent_Cancelled _self;
  final $Res Function(FfiJobEvent_Cancelled) _then;

/// Create a copy of FfiJobEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,}) {
  return _then(FfiJobEvent_Cancelled(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc
mixin _$FfiMetadataFieldPatch {





@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiMetadataFieldPatch);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'FfiMetadataFieldPatch()';
}


}

/// @nodoc
class $FfiMetadataFieldPatchCopyWith<$Res>  {
$FfiMetadataFieldPatchCopyWith(FfiMetadataFieldPatch _, $Res Function(FfiMetadataFieldPatch) __);
}


/// Adds pattern-matching-related methods to [FfiMetadataFieldPatch].
extension FfiMetadataFieldPatchPatterns on FfiMetadataFieldPatch {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( FfiMetadataFieldPatch_Preserve value)?  preserve,TResult Function( FfiMetadataFieldPatch_Set value)?  set_,TResult Function( FfiMetadataFieldPatch_Clear value)?  clear,required TResult orElse(),}){
final _that = this;
switch (_that) {
case FfiMetadataFieldPatch_Preserve() when preserve != null:
return preserve(_that);case FfiMetadataFieldPatch_Set() when set_ != null:
return set_(_that);case FfiMetadataFieldPatch_Clear() when clear != null:
return clear(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( FfiMetadataFieldPatch_Preserve value)  preserve,required TResult Function( FfiMetadataFieldPatch_Set value)  set_,required TResult Function( FfiMetadataFieldPatch_Clear value)  clear,}){
final _that = this;
switch (_that) {
case FfiMetadataFieldPatch_Preserve():
return preserve(_that);case FfiMetadataFieldPatch_Set():
return set_(_that);case FfiMetadataFieldPatch_Clear():
return clear(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( FfiMetadataFieldPatch_Preserve value)?  preserve,TResult? Function( FfiMetadataFieldPatch_Set value)?  set_,TResult? Function( FfiMetadataFieldPatch_Clear value)?  clear,}){
final _that = this;
switch (_that) {
case FfiMetadataFieldPatch_Preserve() when preserve != null:
return preserve(_that);case FfiMetadataFieldPatch_Set() when set_ != null:
return set_(_that);case FfiMetadataFieldPatch_Clear() when clear != null:
return clear(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function()?  preserve,TResult Function( String field0)?  set_,TResult Function()?  clear,required TResult orElse(),}) {final _that = this;
switch (_that) {
case FfiMetadataFieldPatch_Preserve() when preserve != null:
return preserve();case FfiMetadataFieldPatch_Set() when set_ != null:
return set_(_that.field0);case FfiMetadataFieldPatch_Clear() when clear != null:
return clear();case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function()  preserve,required TResult Function( String field0)  set_,required TResult Function()  clear,}) {final _that = this;
switch (_that) {
case FfiMetadataFieldPatch_Preserve():
return preserve();case FfiMetadataFieldPatch_Set():
return set_(_that.field0);case FfiMetadataFieldPatch_Clear():
return clear();}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function()?  preserve,TResult? Function( String field0)?  set_,TResult? Function()?  clear,}) {final _that = this;
switch (_that) {
case FfiMetadataFieldPatch_Preserve() when preserve != null:
return preserve();case FfiMetadataFieldPatch_Set() when set_ != null:
return set_(_that.field0);case FfiMetadataFieldPatch_Clear() when clear != null:
return clear();case _:
  return null;

}
}

}

/// @nodoc


class FfiMetadataFieldPatch_Preserve extends FfiMetadataFieldPatch {
  const FfiMetadataFieldPatch_Preserve(): super._();
  






@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiMetadataFieldPatch_Preserve);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'FfiMetadataFieldPatch.preserve()';
}


}




/// @nodoc


class FfiMetadataFieldPatch_Set extends FfiMetadataFieldPatch {
  const FfiMetadataFieldPatch_Set(this.field0): super._();
  

 final  String field0;

/// Create a copy of FfiMetadataFieldPatch
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiMetadataFieldPatch_SetCopyWith<FfiMetadataFieldPatch_Set> get copyWith => _$FfiMetadataFieldPatch_SetCopyWithImpl<FfiMetadataFieldPatch_Set>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiMetadataFieldPatch_Set&&(identical(other.field0, field0) || other.field0 == field0));
}


@override
int get hashCode => Object.hash(runtimeType,field0);

@override
String toString() {
  return 'FfiMetadataFieldPatch.set_(field0: $field0)';
}


}

/// @nodoc
abstract mixin class $FfiMetadataFieldPatch_SetCopyWith<$Res> implements $FfiMetadataFieldPatchCopyWith<$Res> {
  factory $FfiMetadataFieldPatch_SetCopyWith(FfiMetadataFieldPatch_Set value, $Res Function(FfiMetadataFieldPatch_Set) _then) = _$FfiMetadataFieldPatch_SetCopyWithImpl;
@useResult
$Res call({
 String field0
});




}
/// @nodoc
class _$FfiMetadataFieldPatch_SetCopyWithImpl<$Res>
    implements $FfiMetadataFieldPatch_SetCopyWith<$Res> {
  _$FfiMetadataFieldPatch_SetCopyWithImpl(this._self, this._then);

  final FfiMetadataFieldPatch_Set _self;
  final $Res Function(FfiMetadataFieldPatch_Set) _then;

/// Create a copy of FfiMetadataFieldPatch
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? field0 = null,}) {
  return _then(FfiMetadataFieldPatch_Set(
null == field0 ? _self.field0 : field0 // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class FfiMetadataFieldPatch_Clear extends FfiMetadataFieldPatch {
  const FfiMetadataFieldPatch_Clear(): super._();
  






@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiMetadataFieldPatch_Clear);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'FfiMetadataFieldPatch.clear()';
}


}




/// @nodoc
mixin _$FfiModelDownloadEvent {

/// Active cancellable job identifier.
 String get jobId;
/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiModelDownloadEventCopyWith<FfiModelDownloadEvent> get copyWith => _$FfiModelDownloadEventCopyWithImpl<FfiModelDownloadEvent>(this as FfiModelDownloadEvent, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiModelDownloadEvent&&(identical(other.jobId, jobId) || other.jobId == jobId));
}


@override
int get hashCode => Object.hash(runtimeType,jobId);

@override
String toString() {
  return 'FfiModelDownloadEvent(jobId: $jobId)';
}


}

/// @nodoc
abstract mixin class $FfiModelDownloadEventCopyWith<$Res>  {
  factory $FfiModelDownloadEventCopyWith(FfiModelDownloadEvent value, $Res Function(FfiModelDownloadEvent) _then) = _$FfiModelDownloadEventCopyWithImpl;
@useResult
$Res call({
 String jobId
});




}
/// @nodoc
class _$FfiModelDownloadEventCopyWithImpl<$Res>
    implements $FfiModelDownloadEventCopyWith<$Res> {
  _$FfiModelDownloadEventCopyWithImpl(this._self, this._then);

  final FfiModelDownloadEvent _self;
  final $Res Function(FfiModelDownloadEvent) _then;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') @override $Res call({Object? jobId = null,}) {
  return _then(_self.copyWith(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}

}


/// Adds pattern-matching-related methods to [FfiModelDownloadEvent].
extension FfiModelDownloadEventPatterns on FfiModelDownloadEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( FfiModelDownloadEvent_Started value)?  started,TResult Function( FfiModelDownloadEvent_Progress value)?  progress,TResult Function( FfiModelDownloadEvent_Finished value)?  finished,required TResult orElse(),}){
final _that = this;
switch (_that) {
case FfiModelDownloadEvent_Started() when started != null:
return started(_that);case FfiModelDownloadEvent_Progress() when progress != null:
return progress(_that);case FfiModelDownloadEvent_Finished() when finished != null:
return finished(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( FfiModelDownloadEvent_Started value)  started,required TResult Function( FfiModelDownloadEvent_Progress value)  progress,required TResult Function( FfiModelDownloadEvent_Finished value)  finished,}){
final _that = this;
switch (_that) {
case FfiModelDownloadEvent_Started():
return started(_that);case FfiModelDownloadEvent_Progress():
return progress(_that);case FfiModelDownloadEvent_Finished():
return finished(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( FfiModelDownloadEvent_Started value)?  started,TResult? Function( FfiModelDownloadEvent_Progress value)?  progress,TResult? Function( FfiModelDownloadEvent_Finished value)?  finished,}){
final _that = this;
switch (_that) {
case FfiModelDownloadEvent_Started() when started != null:
return started(_that);case FfiModelDownloadEvent_Progress() when progress != null:
return progress(_that);case FfiModelDownloadEvent_Finished() when finished != null:
return finished(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( String jobId,  String manifestUrl)?  started,TResult Function( String jobId,  String packageId,  String fileRelPath,  BigInt bytesDownloaded,  BigInt? totalBytes,  BigInt resumedFromBytes)?  progress,TResult Function( String jobId,  FfiInstalledModelRecord record)?  finished,required TResult orElse(),}) {final _that = this;
switch (_that) {
case FfiModelDownloadEvent_Started() when started != null:
return started(_that.jobId,_that.manifestUrl);case FfiModelDownloadEvent_Progress() when progress != null:
return progress(_that.jobId,_that.packageId,_that.fileRelPath,_that.bytesDownloaded,_that.totalBytes,_that.resumedFromBytes);case FfiModelDownloadEvent_Finished() when finished != null:
return finished(_that.jobId,_that.record);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( String jobId,  String manifestUrl)  started,required TResult Function( String jobId,  String packageId,  String fileRelPath,  BigInt bytesDownloaded,  BigInt? totalBytes,  BigInt resumedFromBytes)  progress,required TResult Function( String jobId,  FfiInstalledModelRecord record)  finished,}) {final _that = this;
switch (_that) {
case FfiModelDownloadEvent_Started():
return started(_that.jobId,_that.manifestUrl);case FfiModelDownloadEvent_Progress():
return progress(_that.jobId,_that.packageId,_that.fileRelPath,_that.bytesDownloaded,_that.totalBytes,_that.resumedFromBytes);case FfiModelDownloadEvent_Finished():
return finished(_that.jobId,_that.record);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( String jobId,  String manifestUrl)?  started,TResult? Function( String jobId,  String packageId,  String fileRelPath,  BigInt bytesDownloaded,  BigInt? totalBytes,  BigInt resumedFromBytes)?  progress,TResult? Function( String jobId,  FfiInstalledModelRecord record)?  finished,}) {final _that = this;
switch (_that) {
case FfiModelDownloadEvent_Started() when started != null:
return started(_that.jobId,_that.manifestUrl);case FfiModelDownloadEvent_Progress() when progress != null:
return progress(_that.jobId,_that.packageId,_that.fileRelPath,_that.bytesDownloaded,_that.totalBytes,_that.resumedFromBytes);case FfiModelDownloadEvent_Finished() when finished != null:
return finished(_that.jobId,_that.record);case _:
  return null;

}
}

}

/// @nodoc


class FfiModelDownloadEvent_Started extends FfiModelDownloadEvent {
  const FfiModelDownloadEvent_Started({required this.jobId, required this.manifestUrl}): super._();
  

/// Active cancellable job identifier.
@override final  String jobId;
/// Manifest URL being fetched.
 final  String manifestUrl;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiModelDownloadEvent_StartedCopyWith<FfiModelDownloadEvent_Started> get copyWith => _$FfiModelDownloadEvent_StartedCopyWithImpl<FfiModelDownloadEvent_Started>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiModelDownloadEvent_Started&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.manifestUrl, manifestUrl) || other.manifestUrl == manifestUrl));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,manifestUrl);

@override
String toString() {
  return 'FfiModelDownloadEvent.started(jobId: $jobId, manifestUrl: $manifestUrl)';
}


}

/// @nodoc
abstract mixin class $FfiModelDownloadEvent_StartedCopyWith<$Res> implements $FfiModelDownloadEventCopyWith<$Res> {
  factory $FfiModelDownloadEvent_StartedCopyWith(FfiModelDownloadEvent_Started value, $Res Function(FfiModelDownloadEvent_Started) _then) = _$FfiModelDownloadEvent_StartedCopyWithImpl;
@override @useResult
$Res call({
 String jobId, String manifestUrl
});




}
/// @nodoc
class _$FfiModelDownloadEvent_StartedCopyWithImpl<$Res>
    implements $FfiModelDownloadEvent_StartedCopyWith<$Res> {
  _$FfiModelDownloadEvent_StartedCopyWithImpl(this._self, this._then);

  final FfiModelDownloadEvent_Started _self;
  final $Res Function(FfiModelDownloadEvent_Started) _then;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? manifestUrl = null,}) {
  return _then(FfiModelDownloadEvent_Started(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,manifestUrl: null == manifestUrl ? _self.manifestUrl : manifestUrl // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class FfiModelDownloadEvent_Progress extends FfiModelDownloadEvent {
  const FfiModelDownloadEvent_Progress({required this.jobId, required this.packageId, required this.fileRelPath, required this.bytesDownloaded, this.totalBytes, required this.resumedFromBytes}): super._();
  

/// Active cancellable job identifier.
@override final  String jobId;
/// Target package identifier.
 final  String packageId;
/// Artifact path inside package.
 final  String fileRelPath;
/// Verified cumulative bytes transferred for this artifact so far.
 final  BigInt bytesDownloaded;
/// Total artifact size in bytes if known.
 final  BigInt? totalBytes;
/// Resumed offset in bytes (`0` for fresh downloads).
 final  BigInt resumedFromBytes;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiModelDownloadEvent_ProgressCopyWith<FfiModelDownloadEvent_Progress> get copyWith => _$FfiModelDownloadEvent_ProgressCopyWithImpl<FfiModelDownloadEvent_Progress>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiModelDownloadEvent_Progress&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.packageId, packageId) || other.packageId == packageId)&&(identical(other.fileRelPath, fileRelPath) || other.fileRelPath == fileRelPath)&&(identical(other.bytesDownloaded, bytesDownloaded) || other.bytesDownloaded == bytesDownloaded)&&(identical(other.totalBytes, totalBytes) || other.totalBytes == totalBytes)&&(identical(other.resumedFromBytes, resumedFromBytes) || other.resumedFromBytes == resumedFromBytes));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,packageId,fileRelPath,bytesDownloaded,totalBytes,resumedFromBytes);

@override
String toString() {
  return 'FfiModelDownloadEvent.progress(jobId: $jobId, packageId: $packageId, fileRelPath: $fileRelPath, bytesDownloaded: $bytesDownloaded, totalBytes: $totalBytes, resumedFromBytes: $resumedFromBytes)';
}


}

/// @nodoc
abstract mixin class $FfiModelDownloadEvent_ProgressCopyWith<$Res> implements $FfiModelDownloadEventCopyWith<$Res> {
  factory $FfiModelDownloadEvent_ProgressCopyWith(FfiModelDownloadEvent_Progress value, $Res Function(FfiModelDownloadEvent_Progress) _then) = _$FfiModelDownloadEvent_ProgressCopyWithImpl;
@override @useResult
$Res call({
 String jobId, String packageId, String fileRelPath, BigInt bytesDownloaded, BigInt? totalBytes, BigInt resumedFromBytes
});




}
/// @nodoc
class _$FfiModelDownloadEvent_ProgressCopyWithImpl<$Res>
    implements $FfiModelDownloadEvent_ProgressCopyWith<$Res> {
  _$FfiModelDownloadEvent_ProgressCopyWithImpl(this._self, this._then);

  final FfiModelDownloadEvent_Progress _self;
  final $Res Function(FfiModelDownloadEvent_Progress) _then;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? packageId = null,Object? fileRelPath = null,Object? bytesDownloaded = null,Object? totalBytes = freezed,Object? resumedFromBytes = null,}) {
  return _then(FfiModelDownloadEvent_Progress(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,packageId: null == packageId ? _self.packageId : packageId // ignore: cast_nullable_to_non_nullable
as String,fileRelPath: null == fileRelPath ? _self.fileRelPath : fileRelPath // ignore: cast_nullable_to_non_nullable
as String,bytesDownloaded: null == bytesDownloaded ? _self.bytesDownloaded : bytesDownloaded // ignore: cast_nullable_to_non_nullable
as BigInt,totalBytes: freezed == totalBytes ? _self.totalBytes : totalBytes // ignore: cast_nullable_to_non_nullable
as BigInt?,resumedFromBytes: null == resumedFromBytes ? _self.resumedFromBytes : resumedFromBytes // ignore: cast_nullable_to_non_nullable
as BigInt,
  ));
}


}

/// @nodoc


class FfiModelDownloadEvent_Finished extends FfiModelDownloadEvent {
  const FfiModelDownloadEvent_Finished({required this.jobId, required this.record}): super._();
  

/// Active cancellable job identifier.
@override final  String jobId;
/// Newly installed verified model record.
 final  FfiInstalledModelRecord record;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@override @JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiModelDownloadEvent_FinishedCopyWith<FfiModelDownloadEvent_Finished> get copyWith => _$FfiModelDownloadEvent_FinishedCopyWithImpl<FfiModelDownloadEvent_Finished>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiModelDownloadEvent_Finished&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.record, record) || other.record == record));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,record);

@override
String toString() {
  return 'FfiModelDownloadEvent.finished(jobId: $jobId, record: $record)';
}


}

/// @nodoc
abstract mixin class $FfiModelDownloadEvent_FinishedCopyWith<$Res> implements $FfiModelDownloadEventCopyWith<$Res> {
  factory $FfiModelDownloadEvent_FinishedCopyWith(FfiModelDownloadEvent_Finished value, $Res Function(FfiModelDownloadEvent_Finished) _then) = _$FfiModelDownloadEvent_FinishedCopyWithImpl;
@override @useResult
$Res call({
 String jobId, FfiInstalledModelRecord record
});




}
/// @nodoc
class _$FfiModelDownloadEvent_FinishedCopyWithImpl<$Res>
    implements $FfiModelDownloadEvent_FinishedCopyWith<$Res> {
  _$FfiModelDownloadEvent_FinishedCopyWithImpl(this._self, this._then);

  final FfiModelDownloadEvent_Finished _self;
  final $Res Function(FfiModelDownloadEvent_Finished) _then;

/// Create a copy of FfiModelDownloadEvent
/// with the given fields replaced by the non-null parameter values.
@override @pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? record = null,}) {
  return _then(FfiModelDownloadEvent_Finished(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,record: null == record ? _self.record : record // ignore: cast_nullable_to_non_nullable
as FfiInstalledModelRecord,
  ));
}


}

/// @nodoc
mixin _$FfiOcrStreamEvent {





@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiOcrStreamEvent);
}


@override
int get hashCode => runtimeType.hashCode;

@override
String toString() {
  return 'FfiOcrStreamEvent()';
}


}

/// @nodoc
class $FfiOcrStreamEventCopyWith<$Res>  {
$FfiOcrStreamEventCopyWith(FfiOcrStreamEvent _, $Res Function(FfiOcrStreamEvent) __);
}


/// Adds pattern-matching-related methods to [FfiOcrStreamEvent].
extension FfiOcrStreamEventPatterns on FfiOcrStreamEvent {
/// A variant of `map` that fallback to returning `orElse`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeMap<TResult extends Object?>({TResult Function( FfiOcrStreamEvent_Started value)?  started,TResult Function( FfiOcrStreamEvent_PageCompleted value)?  pageCompleted,TResult Function( FfiOcrStreamEvent_Paused value)?  paused,TResult Function( FfiOcrStreamEvent_Resumed value)?  resumed,TResult Function( FfiOcrStreamEvent_Finished value)?  finished,required TResult orElse(),}){
final _that = this;
switch (_that) {
case FfiOcrStreamEvent_Started() when started != null:
return started(_that);case FfiOcrStreamEvent_PageCompleted() when pageCompleted != null:
return pageCompleted(_that);case FfiOcrStreamEvent_Paused() when paused != null:
return paused(_that);case FfiOcrStreamEvent_Resumed() when resumed != null:
return resumed(_that);case FfiOcrStreamEvent_Finished() when finished != null:
return finished(_that);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// Callbacks receives the raw object, upcasted.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case final Subclass2 value:
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult map<TResult extends Object?>({required TResult Function( FfiOcrStreamEvent_Started value)  started,required TResult Function( FfiOcrStreamEvent_PageCompleted value)  pageCompleted,required TResult Function( FfiOcrStreamEvent_Paused value)  paused,required TResult Function( FfiOcrStreamEvent_Resumed value)  resumed,required TResult Function( FfiOcrStreamEvent_Finished value)  finished,}){
final _that = this;
switch (_that) {
case FfiOcrStreamEvent_Started():
return started(_that);case FfiOcrStreamEvent_PageCompleted():
return pageCompleted(_that);case FfiOcrStreamEvent_Paused():
return paused(_that);case FfiOcrStreamEvent_Resumed():
return resumed(_that);case FfiOcrStreamEvent_Finished():
return finished(_that);}
}
/// A variant of `map` that fallback to returning `null`.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case final Subclass value:
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? mapOrNull<TResult extends Object?>({TResult? Function( FfiOcrStreamEvent_Started value)?  started,TResult? Function( FfiOcrStreamEvent_PageCompleted value)?  pageCompleted,TResult? Function( FfiOcrStreamEvent_Paused value)?  paused,TResult? Function( FfiOcrStreamEvent_Resumed value)?  resumed,TResult? Function( FfiOcrStreamEvent_Finished value)?  finished,}){
final _that = this;
switch (_that) {
case FfiOcrStreamEvent_Started() when started != null:
return started(_that);case FfiOcrStreamEvent_PageCompleted() when pageCompleted != null:
return pageCompleted(_that);case FfiOcrStreamEvent_Paused() when paused != null:
return paused(_that);case FfiOcrStreamEvent_Resumed() when resumed != null:
return resumed(_that);case FfiOcrStreamEvent_Finished() when finished != null:
return finished(_that);case _:
  return null;

}
}
/// A variant of `when` that fallback to an `orElse` callback.
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return orElse();
/// }
/// ```

@optionalTypeArgs TResult maybeWhen<TResult extends Object?>({TResult Function( String jobId,  String docId,  int totalPages,  String engineId)?  started,TResult Function( String jobId,  int completed,  int totalPages,  FfiOcrPageProgress page)?  pageCompleted,TResult Function( String jobId,  int completed,  int totalPages)?  paused,TResult Function( String jobId,  int completed,  int totalPages)?  resumed,TResult Function( FfiOcrDocumentSummary summary)?  finished,required TResult orElse(),}) {final _that = this;
switch (_that) {
case FfiOcrStreamEvent_Started() when started != null:
return started(_that.jobId,_that.docId,_that.totalPages,_that.engineId);case FfiOcrStreamEvent_PageCompleted() when pageCompleted != null:
return pageCompleted(_that.jobId,_that.completed,_that.totalPages,_that.page);case FfiOcrStreamEvent_Paused() when paused != null:
return paused(_that.jobId,_that.completed,_that.totalPages);case FfiOcrStreamEvent_Resumed() when resumed != null:
return resumed(_that.jobId,_that.completed,_that.totalPages);case FfiOcrStreamEvent_Finished() when finished != null:
return finished(_that.summary);case _:
  return orElse();

}
}
/// A `switch`-like method, using callbacks.
///
/// As opposed to `map`, this offers destructuring.
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case Subclass2(:final field2):
///     return ...;
/// }
/// ```

@optionalTypeArgs TResult when<TResult extends Object?>({required TResult Function( String jobId,  String docId,  int totalPages,  String engineId)  started,required TResult Function( String jobId,  int completed,  int totalPages,  FfiOcrPageProgress page)  pageCompleted,required TResult Function( String jobId,  int completed,  int totalPages)  paused,required TResult Function( String jobId,  int completed,  int totalPages)  resumed,required TResult Function( FfiOcrDocumentSummary summary)  finished,}) {final _that = this;
switch (_that) {
case FfiOcrStreamEvent_Started():
return started(_that.jobId,_that.docId,_that.totalPages,_that.engineId);case FfiOcrStreamEvent_PageCompleted():
return pageCompleted(_that.jobId,_that.completed,_that.totalPages,_that.page);case FfiOcrStreamEvent_Paused():
return paused(_that.jobId,_that.completed,_that.totalPages);case FfiOcrStreamEvent_Resumed():
return resumed(_that.jobId,_that.completed,_that.totalPages);case FfiOcrStreamEvent_Finished():
return finished(_that.summary);}
}
/// A variant of `when` that fallback to returning `null`
///
/// It is equivalent to doing:
/// ```dart
/// switch (sealedClass) {
///   case Subclass(:final field):
///     return ...;
///   case _:
///     return null;
/// }
/// ```

@optionalTypeArgs TResult? whenOrNull<TResult extends Object?>({TResult? Function( String jobId,  String docId,  int totalPages,  String engineId)?  started,TResult? Function( String jobId,  int completed,  int totalPages,  FfiOcrPageProgress page)?  pageCompleted,TResult? Function( String jobId,  int completed,  int totalPages)?  paused,TResult? Function( String jobId,  int completed,  int totalPages)?  resumed,TResult? Function( FfiOcrDocumentSummary summary)?  finished,}) {final _that = this;
switch (_that) {
case FfiOcrStreamEvent_Started() when started != null:
return started(_that.jobId,_that.docId,_that.totalPages,_that.engineId);case FfiOcrStreamEvent_PageCompleted() when pageCompleted != null:
return pageCompleted(_that.jobId,_that.completed,_that.totalPages,_that.page);case FfiOcrStreamEvent_Paused() when paused != null:
return paused(_that.jobId,_that.completed,_that.totalPages);case FfiOcrStreamEvent_Resumed() when resumed != null:
return resumed(_that.jobId,_that.completed,_that.totalPages);case FfiOcrStreamEvent_Finished() when finished != null:
return finished(_that.summary);case _:
  return null;

}
}

}

/// @nodoc


class FfiOcrStreamEvent_Started extends FfiOcrStreamEvent {
  const FfiOcrStreamEvent_Started({required this.jobId, required this.docId, required this.totalPages, required this.engineId}): super._();
  

/// Active job identifier.
 final  String jobId;
/// Target document identifier.
 final  String docId;
/// Total page count.
 final  int totalPages;
/// Bound OCR engine identifier.
 final  String engineId;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiOcrStreamEvent_StartedCopyWith<FfiOcrStreamEvent_Started> get copyWith => _$FfiOcrStreamEvent_StartedCopyWithImpl<FfiOcrStreamEvent_Started>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiOcrStreamEvent_Started&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.docId, docId) || other.docId == docId)&&(identical(other.totalPages, totalPages) || other.totalPages == totalPages)&&(identical(other.engineId, engineId) || other.engineId == engineId));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,docId,totalPages,engineId);

@override
String toString() {
  return 'FfiOcrStreamEvent.started(jobId: $jobId, docId: $docId, totalPages: $totalPages, engineId: $engineId)';
}


}

/// @nodoc
abstract mixin class $FfiOcrStreamEvent_StartedCopyWith<$Res> implements $FfiOcrStreamEventCopyWith<$Res> {
  factory $FfiOcrStreamEvent_StartedCopyWith(FfiOcrStreamEvent_Started value, $Res Function(FfiOcrStreamEvent_Started) _then) = _$FfiOcrStreamEvent_StartedCopyWithImpl;
@useResult
$Res call({
 String jobId, String docId, int totalPages, String engineId
});




}
/// @nodoc
class _$FfiOcrStreamEvent_StartedCopyWithImpl<$Res>
    implements $FfiOcrStreamEvent_StartedCopyWith<$Res> {
  _$FfiOcrStreamEvent_StartedCopyWithImpl(this._self, this._then);

  final FfiOcrStreamEvent_Started _self;
  final $Res Function(FfiOcrStreamEvent_Started) _then;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? docId = null,Object? totalPages = null,Object? engineId = null,}) {
  return _then(FfiOcrStreamEvent_Started(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,docId: null == docId ? _self.docId : docId // ignore: cast_nullable_to_non_nullable
as String,totalPages: null == totalPages ? _self.totalPages : totalPages // ignore: cast_nullable_to_non_nullable
as int,engineId: null == engineId ? _self.engineId : engineId // ignore: cast_nullable_to_non_nullable
as String,
  ));
}


}

/// @nodoc


class FfiOcrStreamEvent_PageCompleted extends FfiOcrStreamEvent {
  const FfiOcrStreamEvent_PageCompleted({required this.jobId, required this.completed, required this.totalPages, required this.page}): super._();
  

/// Active job identifier.
 final  String jobId;
/// Completed pages so far.
 final  int completed;
/// Total page count.
 final  int totalPages;
/// Per-page outcome details.
 final  FfiOcrPageProgress page;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiOcrStreamEvent_PageCompletedCopyWith<FfiOcrStreamEvent_PageCompleted> get copyWith => _$FfiOcrStreamEvent_PageCompletedCopyWithImpl<FfiOcrStreamEvent_PageCompleted>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiOcrStreamEvent_PageCompleted&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.totalPages, totalPages) || other.totalPages == totalPages)&&(identical(other.page, page) || other.page == page));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,totalPages,page);

@override
String toString() {
  return 'FfiOcrStreamEvent.pageCompleted(jobId: $jobId, completed: $completed, totalPages: $totalPages, page: $page)';
}


}

/// @nodoc
abstract mixin class $FfiOcrStreamEvent_PageCompletedCopyWith<$Res> implements $FfiOcrStreamEventCopyWith<$Res> {
  factory $FfiOcrStreamEvent_PageCompletedCopyWith(FfiOcrStreamEvent_PageCompleted value, $Res Function(FfiOcrStreamEvent_PageCompleted) _then) = _$FfiOcrStreamEvent_PageCompletedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int totalPages, FfiOcrPageProgress page
});




}
/// @nodoc
class _$FfiOcrStreamEvent_PageCompletedCopyWithImpl<$Res>
    implements $FfiOcrStreamEvent_PageCompletedCopyWith<$Res> {
  _$FfiOcrStreamEvent_PageCompletedCopyWithImpl(this._self, this._then);

  final FfiOcrStreamEvent_PageCompleted _self;
  final $Res Function(FfiOcrStreamEvent_PageCompleted) _then;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? totalPages = null,Object? page = null,}) {
  return _then(FfiOcrStreamEvent_PageCompleted(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,totalPages: null == totalPages ? _self.totalPages : totalPages // ignore: cast_nullable_to_non_nullable
as int,page: null == page ? _self.page : page // ignore: cast_nullable_to_non_nullable
as FfiOcrPageProgress,
  ));
}


}

/// @nodoc


class FfiOcrStreamEvent_Paused extends FfiOcrStreamEvent {
  const FfiOcrStreamEvent_Paused({required this.jobId, required this.completed, required this.totalPages}): super._();
  

/// Active job identifier.
 final  String jobId;
/// Completed pages when paused.
 final  int completed;
/// Total page count.
 final  int totalPages;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiOcrStreamEvent_PausedCopyWith<FfiOcrStreamEvent_Paused> get copyWith => _$FfiOcrStreamEvent_PausedCopyWithImpl<FfiOcrStreamEvent_Paused>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiOcrStreamEvent_Paused&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.totalPages, totalPages) || other.totalPages == totalPages));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,totalPages);

@override
String toString() {
  return 'FfiOcrStreamEvent.paused(jobId: $jobId, completed: $completed, totalPages: $totalPages)';
}


}

/// @nodoc
abstract mixin class $FfiOcrStreamEvent_PausedCopyWith<$Res> implements $FfiOcrStreamEventCopyWith<$Res> {
  factory $FfiOcrStreamEvent_PausedCopyWith(FfiOcrStreamEvent_Paused value, $Res Function(FfiOcrStreamEvent_Paused) _then) = _$FfiOcrStreamEvent_PausedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int totalPages
});




}
/// @nodoc
class _$FfiOcrStreamEvent_PausedCopyWithImpl<$Res>
    implements $FfiOcrStreamEvent_PausedCopyWith<$Res> {
  _$FfiOcrStreamEvent_PausedCopyWithImpl(this._self, this._then);

  final FfiOcrStreamEvent_Paused _self;
  final $Res Function(FfiOcrStreamEvent_Paused) _then;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? totalPages = null,}) {
  return _then(FfiOcrStreamEvent_Paused(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,totalPages: null == totalPages ? _self.totalPages : totalPages // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class FfiOcrStreamEvent_Resumed extends FfiOcrStreamEvent {
  const FfiOcrStreamEvent_Resumed({required this.jobId, required this.completed, required this.totalPages}): super._();
  

/// Active job identifier.
 final  String jobId;
/// Completed pages upon resume.
 final  int completed;
/// Total page count.
 final  int totalPages;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiOcrStreamEvent_ResumedCopyWith<FfiOcrStreamEvent_Resumed> get copyWith => _$FfiOcrStreamEvent_ResumedCopyWithImpl<FfiOcrStreamEvent_Resumed>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiOcrStreamEvent_Resumed&&(identical(other.jobId, jobId) || other.jobId == jobId)&&(identical(other.completed, completed) || other.completed == completed)&&(identical(other.totalPages, totalPages) || other.totalPages == totalPages));
}


@override
int get hashCode => Object.hash(runtimeType,jobId,completed,totalPages);

@override
String toString() {
  return 'FfiOcrStreamEvent.resumed(jobId: $jobId, completed: $completed, totalPages: $totalPages)';
}


}

/// @nodoc
abstract mixin class $FfiOcrStreamEvent_ResumedCopyWith<$Res> implements $FfiOcrStreamEventCopyWith<$Res> {
  factory $FfiOcrStreamEvent_ResumedCopyWith(FfiOcrStreamEvent_Resumed value, $Res Function(FfiOcrStreamEvent_Resumed) _then) = _$FfiOcrStreamEvent_ResumedCopyWithImpl;
@useResult
$Res call({
 String jobId, int completed, int totalPages
});




}
/// @nodoc
class _$FfiOcrStreamEvent_ResumedCopyWithImpl<$Res>
    implements $FfiOcrStreamEvent_ResumedCopyWith<$Res> {
  _$FfiOcrStreamEvent_ResumedCopyWithImpl(this._self, this._then);

  final FfiOcrStreamEvent_Resumed _self;
  final $Res Function(FfiOcrStreamEvent_Resumed) _then;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? jobId = null,Object? completed = null,Object? totalPages = null,}) {
  return _then(FfiOcrStreamEvent_Resumed(
jobId: null == jobId ? _self.jobId : jobId // ignore: cast_nullable_to_non_nullable
as String,completed: null == completed ? _self.completed : completed // ignore: cast_nullable_to_non_nullable
as int,totalPages: null == totalPages ? _self.totalPages : totalPages // ignore: cast_nullable_to_non_nullable
as int,
  ));
}


}

/// @nodoc


class FfiOcrStreamEvent_Finished extends FfiOcrStreamEvent {
  const FfiOcrStreamEvent_Finished({required this.summary}): super._();
  

/// Aggregate document OCR summary.
 final  FfiOcrDocumentSummary summary;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@JsonKey(includeFromJson: false, includeToJson: false)
@pragma('vm:prefer-inline')
$FfiOcrStreamEvent_FinishedCopyWith<FfiOcrStreamEvent_Finished> get copyWith => _$FfiOcrStreamEvent_FinishedCopyWithImpl<FfiOcrStreamEvent_Finished>(this, _$identity);



@override
bool operator ==(Object other) {
  return identical(this, other) || (other.runtimeType == runtimeType&&other is FfiOcrStreamEvent_Finished&&(identical(other.summary, summary) || other.summary == summary));
}


@override
int get hashCode => Object.hash(runtimeType,summary);

@override
String toString() {
  return 'FfiOcrStreamEvent.finished(summary: $summary)';
}


}

/// @nodoc
abstract mixin class $FfiOcrStreamEvent_FinishedCopyWith<$Res> implements $FfiOcrStreamEventCopyWith<$Res> {
  factory $FfiOcrStreamEvent_FinishedCopyWith(FfiOcrStreamEvent_Finished value, $Res Function(FfiOcrStreamEvent_Finished) _then) = _$FfiOcrStreamEvent_FinishedCopyWithImpl;
@useResult
$Res call({
 FfiOcrDocumentSummary summary
});




}
/// @nodoc
class _$FfiOcrStreamEvent_FinishedCopyWithImpl<$Res>
    implements $FfiOcrStreamEvent_FinishedCopyWith<$Res> {
  _$FfiOcrStreamEvent_FinishedCopyWithImpl(this._self, this._then);

  final FfiOcrStreamEvent_Finished _self;
  final $Res Function(FfiOcrStreamEvent_Finished) _then;

/// Create a copy of FfiOcrStreamEvent
/// with the given fields replaced by the non-null parameter values.
@pragma('vm:prefer-inline') $Res call({Object? summary = null,}) {
  return _then(FfiOcrStreamEvent_Finished(
summary: null == summary ? _self.summary : summary // ignore: cast_nullable_to_non_nullable
as FfiOcrDocumentSummary,
  ));
}


}

// dart format on
