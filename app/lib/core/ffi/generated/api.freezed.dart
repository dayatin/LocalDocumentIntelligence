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

// dart format on
