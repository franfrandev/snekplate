#pragma version ^0.4.1

event Credited:
    player: indexed(address)
    amount: uint256

points: HashMap[address, uint256]


@internal
def add(player: address, amount: uint256):
    """
    @notice Add points to a player's score.
    @param player The player receiving points.
    @param amount The number of points to add.
    """
    self.points[player] += amount
    log Credited(player=player, amount=amount)


@external
def credit():
    """@notice Give the caller one point."""
    self.add(msg.sender, 1)
