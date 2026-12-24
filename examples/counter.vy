#pragma version ^0.4.1

balance: public(uint256)

@external
def deposit(amount: uint256):
    previous: uint256 = self.balance
    self.balance = previous + amount

@external
def withdraw(amount: uint256):
    assert self.balance >= amount
    self.balance -= amount
