extends Node
## The run: what the player has, held by the autoload.

signal money_changed(amount: int)

var money := 0
var queue: RunQueue
var _secret := 3
var _earned := 0


func _ready() -> void:
	queue = RunQueue.new(4)


func earn(amount: int) -> void:
	money += amount
	_earned += amount
	money_changed.emit(money)
