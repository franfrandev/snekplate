#pragma version ^0.4.1

from . import ledger

uses: ledger

BONUS: constant(uint256) = 10
claimed: HashMap[address, bool]


@external
def claim():
    """@notice Claim a one-time bonus after earning a point."""
    assert ledger.points[msg.sender] > 0, "Earn a point first"
    assert not self.claimed[msg.sender], "Already claimed"
    self.claimed[msg.sender] = True
    ledger.add(msg.sender, BONUS)
