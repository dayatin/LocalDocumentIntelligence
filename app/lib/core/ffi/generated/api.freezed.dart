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




// dart format on
