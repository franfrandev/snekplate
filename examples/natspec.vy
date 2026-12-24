#pragma version ^0.4.1

# @notice Amount added to every quote.
fee: public(uint256)

@internal
@view
def _quote(amount: uint256) -> uint256:
    """
    @notice Calculate the total with fees.
    @dev The fee is added once
         per quote.
    @param amount Amount before fees.
    @return Total amount due.
    """
    return amount + self.fee

@external
@view
def quote(amount: uint256) -> uint256:
    return self._quote(amount)
