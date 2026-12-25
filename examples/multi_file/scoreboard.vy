#pragma version ^0.4.1

from .lib import ledger as bank
from .lib import bonus
from .interfaces import IScoreboard

initializes: bank
initializes: bonus[ledger := bank]

implements: IScoreboard
exports: (bank.credit, bonus.claim)


@external
@view
def score(player: address) -> uint256:
    """@notice Return a player's points on this board."""
    return bank.points[player]


@external
@view
def ahead_of(other: IScoreboard, player: address) -> bool:
    """@notice Compare a player's points on two boards."""
    other_score: uint256 = staticcall other.score(player)
    return bank.points[player] > other_score
