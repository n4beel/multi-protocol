use anchor_lang::prelude::*;
use anchor_spl::token::{self, Token, TokenAccount, Transfer, Mint};

declare_id!("77777777777777777777777777777777");

#[program]
pub mod multi_protocol {
    use super::*;

    pub fn initialize_strategy_vault(
        ctx: Context<InitializeStrategyVault>,
        strategy_type: StrategyType,
        max_slippage: u16,
    ) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        vault.authority = ctx.accounts.authority.key();
        vault.strategy_type = strategy_type;
        vault.max_slippage = max_slippage;
        vault.total_value_locked = 0;
        vault.total_shares = 0;
        vault.performance_fee = 2000; // 20% performance fee
        vault.management_fee = 200; // 2% management fee
        vault.last_fee_collection = Clock::get()?.unix_timestamp;
        vault.is_active = true;
        vault.total_protocols = 0;
        Ok(())
    }

    pub fn add_protocol_integration(
        ctx: Context<AddProtocolIntegration>,
        protocol: ProtocolType,
        protocol_address: Pubkey,
        weight: u16,
    ) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        let integration = &mut ctx.accounts.integration;
        
        require!(vault.is_active, ErrorCode::VaultInactive);
        require!(weight <= 10000, ErrorCode::InvalidWeight); // Max 100%
        
        integration.vault = vault.key();
        integration.protocol = protocol;
        integration.protocol_address = protocol_address;
        integration.weight = weight;
        integration.is_active = true;
        integration.total_deposited = 0;
        integration.total_earned = 0;
        integration.last_harvest = Clock::get()?.unix_timestamp;

        vault.total_protocols = vault.total_protocols.checked_add(1).unwrap();

        emit!(ProtocolAdded {
            vault: vault.key(),
            protocol,
            protocol_address,
            weight,
        });

        Ok(())
    }

    pub fn deposit_funds(
        ctx: Context<DepositFunds>,
        amount: u64,
    ) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        let user_position = &mut ctx.accounts.user_position;
        
        require!(vault.is_active, ErrorCode::VaultInactive);
        require!(amount > 0, ErrorCode::InvalidAmount);

        // Calculate shares to mint
        let shares = if vault.total_shares == 0 {
            amount
        } else {
            (amount as u128)
                .checked_mul(vault.total_shares as u128)
                .unwrap()
                .checked_div(vault.total_value_locked as u128)
                .unwrap() as u64
        };

        // Update vault state
        vault.total_value_locked = vault.total_value_locked.checked_add(amount).unwrap();
        vault.total_shares = vault.total_shares.checked_add(shares).unwrap();

        // Update user position
        if user_position.amount == 0 {
            user_position.user = ctx.accounts.user.key();
            user_position.vault = vault.key();
            user_position.deposited_at = Clock::get()?.unix_timestamp;
        }
        user_position.amount = user_position.amount.checked_add(amount).unwrap();
        user_position.shares = user_position.shares.checked_add(shares).unwrap();

        // Transfer tokens to vault
        transfer_tokens_to_vault(
            &ctx.accounts.vault_token_account,
            &ctx.accounts.user_token_account,
            &ctx.accounts.user,
            &ctx.accounts.token_program,
            amount,
        )?;

        // Distribute funds across protocols
        distribute_funds_across_protocols(ctx, amount)?;

        emit!(FundsDeposited {
            user: ctx.accounts.user.key(),
            amount,
            shares,
            total_value_locked: vault.total_value_locked,
        });

        Ok(())
    }

    pub fn harvest_rewards(ctx: Context<HarvestRewards>) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        let integration = &mut ctx.accounts.integration;
        
        require!(vault.is_active, ErrorCode::VaultInactive);
        require!(integration.is_active, ErrorCode::ProtocolInactive);

        let current_time = Clock::get()?.unix_timestamp;
        
        // Simulate harvesting rewards from protocol
        // In real implementation, this would call external protocol functions
        let rewards = calculate_protocol_rewards(integration)?;
        
        if rewards > 0 {
            integration.total_earned = integration.total_earned.checked_add(rewards).unwrap();
            integration.last_harvest = current_time;
            
            // Update vault TVL
            vault.total_value_locked = vault.total_value_locked.checked_add(rewards).unwrap();
            
            emit!(RewardsHarvested {
                protocol: integration.protocol,
                amount: rewards,
                total_earned: integration.total_earned,
            });
        }

        Ok(())
    }

    pub fn rebalance_portfolio(ctx: Context<RebalancePortfolio>) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        
        require!(vault.is_active, ErrorCode::VaultInactive);
        require!(vault.authority == ctx.accounts.authority.key(), ErrorCode::Unauthorized);

        // Calculate current allocation vs target allocation
        let current_allocations = get_current_allocations(ctx)?;
        let target_allocations = get_target_allocations(ctx)?;
        
        // Execute rebalancing trades
        for (protocol, current_weight, target_weight) in current_allocations.iter().zip(target_allocations.iter()) {
            if current_weight != target_weight {
                let rebalance_amount = calculate_rebalance_amount(
                    vault.total_value_locked,
                    *current_weight,
                    *target_weight,
                )?;
                
                if rebalance_amount > 0 {
                    execute_rebalance_trade(ctx, *protocol, rebalance_amount)?;
                }
            }
        }

        emit!(PortfolioRebalanced {
            vault: vault.key(),
            timestamp: Clock::get()?.unix_timestamp,
        });

        Ok(())
    }

    pub fn withdraw_funds(
        ctx: Context<WithdrawFunds>,
        shares: u64,
    ) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        let user_position = &mut ctx.accounts.user_position;
        
        require!(vault.is_active, ErrorCode::VaultInactive);
        require!(shares <= user_position.shares, ErrorCode::InsufficientShares);
        require!(shares > 0, ErrorCode::InvalidAmount);

        // Calculate withdrawal amount
        let withdrawal_amount = (shares as u128)
            .checked_mul(vault.total_value_locked as u128)
            .unwrap()
            .checked_div(vault.total_shares as u128)
            .unwrap() as u64;

        // Calculate fees
        let fees = calculate_withdrawal_fees(user_position, withdrawal_amount)?;
        let net_withdrawal = withdrawal_amount.checked_sub(fees).unwrap();

        // Update vault state
        vault.total_value_locked = vault.total_value_locked.checked_sub(withdrawal_amount).unwrap();
        vault.total_shares = vault.total_shares.checked_sub(shares).unwrap();

        // Update user position
        user_position.amount = user_position.amount.checked_sub(withdrawal_amount).unwrap();
        user_position.shares = user_position.shares.checked_sub(shares).unwrap();

        // Withdraw from protocols
        withdraw_from_protocols(ctx, withdrawal_amount)?;

        // Transfer tokens to user
        transfer_tokens_from_vault(
            &ctx.accounts.vault_token_account,
            &ctx.accounts.user_token_account,
            &ctx.accounts.vault,
            &ctx.accounts.token_program,
            net_withdrawal,
        )?;

        emit!(FundsWithdrawn {
            user: ctx.accounts.user.key(),
            shares,
            amount: net_withdrawal,
            fees,
        });

        Ok(())
    }

    pub fn emergency_withdraw(ctx: Context<EmergencyWithdraw>) -> Result<()> {
        let vault = &mut ctx.accounts.vault;
        let user_position = &mut ctx.accounts.user_position;
        
        require!(vault.authority == ctx.accounts.authority.key(), ErrorCode::Unauthorized);

        // Calculate emergency withdrawal amount (no fees)
        let withdrawal_amount = (user_position.shares as u128)
            .checked_mul(vault.total_value_locked as u128)
            .unwrap()
            .checked_div(vault.total_shares as u128)
            .unwrap() as u64;

        // Update vault state
        vault.total_value_locked = vault.total_value_locked.checked_sub(withdrawal_amount).unwrap();
        vault.total_shares = vault.total_shares.checked_sub(user_position.shares).unwrap();

        // Emergency withdraw from all protocols
        emergency_withdraw_from_protocols(ctx, withdrawal_amount)?;

        // Transfer tokens to user
        transfer_tokens_from_vault(
            &ctx.accounts.vault_token_account,
            &ctx.accounts.user_token_account,
            &ctx.accounts.vault,
            &ctx.accounts.token_program,
            withdrawal_amount,
        )?;

        // Reset user position
        user_position.amount = 0;
        user_position.shares = 0;

        emit!(EmergencyWithdrawal {
            user: ctx.accounts.user.key(),
            amount: withdrawal_amount,
        });

        Ok(())
    }
}

// Helper functions
fn transfer_tokens_to_vault(
    vault: &AccountInfo,
    user_account: &AccountInfo,
    authority: &Signer,
    token_program: &Program<Token>,
    amount: u64,
) -> Result<()> {
    let cpi_accounts = Transfer {
        from: user_account.to_account_info(),
        to: vault.to_account_info(),
        authority: authority.to_account_info(),
    };
    let cpi_program = token_program.to_account_info();
    let cpi_ctx = CpiContext::new(cpi_program, cpi_accounts);
    token::transfer(cpi_ctx, amount)?;
    Ok(())
}

fn transfer_tokens_from_vault(
    vault: &AccountInfo,
    user_account: &AccountInfo,
    strategy_vault: &Account<StrategyVault>,
    token_program: &Program<Token>,
    amount: u64,
) -> Result<()> {
    let seeds = &[
        b"strategy_vault",
        strategy_vault.authority.as_ref(),
        &[strategy_vault.bump],
    ];
    let signer = &[&seeds[..]];

    let cpi_accounts = Transfer {
        from: vault.to_account_info(),
        to: user_account.to_account_info(),
        authority: strategy_vault.to_account_info(),
    };
    let cpi_program = token_program.to_account_info();
    let cpi_ctx = CpiContext::new_with_signer(cpi_program, cpi_accounts, signer);
    token::transfer(cpi_ctx, amount)?;
    Ok(())
}

fn distribute_funds_across_protocols(ctx: Context<DepositFunds>, amount: u64) -> Result<()> {
    // In a real implementation, this would distribute funds across multiple protocols
    // based on their weights and current allocations
    Ok(())
}

fn calculate_protocol_rewards(integration: &Account<ProtocolIntegration>) -> Result<u64> {
    // Simulate reward calculation based on time since last harvest
    let current_time = Clock::get()?.unix_timestamp;
    let time_elapsed = current_time - integration.last_harvest;
    
    // Simple reward calculation (in reality, this would be more complex)
    let rewards = (integration.total_deposited as u128)
        .checked_mul(time_elapsed as u128)
        .unwrap()
        .checked_div(86400) // 1 day in seconds
        .unwrap()
        .checked_div(100) // 1% daily reward
        .unwrap() as u64;
    
    Ok(rewards)
}

fn get_current_allocations(ctx: Context<RebalancePortfolio>) -> Result<Vec<u16>> {
    // In real implementation, this would query all protocol integrations
    // and calculate current allocation percentages
    Ok(vec![5000, 3000, 2000]) // Example: 50%, 30%, 20%
}

fn get_target_allocations(ctx: Context<RebalancePortfolio>) -> Result<Vec<u16>> {
    // In real implementation, this would get target allocations from strategy config
    Ok(vec![4000, 4000, 2000]) // Example: 40%, 40%, 20%
}

fn calculate_rebalance_amount(tvl: u64, current_weight: u16, target_weight: u16) -> Result<u64> {
    let weight_diff = if target_weight > current_weight {
        target_weight - current_weight
    } else {
        current_weight - target_weight
    };
    
    let rebalance_amount = (tvl as u128)
        .checked_mul(weight_diff as u128)
        .unwrap()
        .checked_div(10000)
        .unwrap() as u64;
    
    Ok(rebalance_amount)
}

fn execute_rebalance_trade(ctx: Context<RebalancePortfolio>, protocol: ProtocolType, amount: u64) -> Result<()> {
    // In real implementation, this would execute trades with external protocols
    // using CPI calls to Raydium, Orca, etc.
    Ok(())
}

fn calculate_withdrawal_fees(user_position: &Account<UserPosition>, amount: u64) -> Result<u64> {
    let current_time = Clock::get()?.unix_timestamp;
    let time_held = current_time - user_position.deposited_at;
    
    // Early withdrawal fee (decreases over time)
    let early_withdrawal_fee = if time_held < 86400 * 7 { // Less than 7 days
        (amount as u128).checked_mul(500).unwrap().checked_div(10000).unwrap() as u64 // 5%
    } else if time_held < 86400 * 30 { // Less than 30 days
        (amount as u128).checked_mul(200).unwrap().checked_div(10000).unwrap() as u64 // 2%
    } else {
        0
    };
    
    Ok(early_withdrawal_fee)
}

fn withdraw_from_protocols(ctx: Context<WithdrawFunds>, amount: u64) -> Result<()> {
    // In real implementation, this would withdraw from all protocol integrations
    // proportionally based on their current allocations
    Ok(())
}

fn emergency_withdraw_from_protocols(ctx: Context<EmergencyWithdraw>, amount: u64) -> Result<()> {
    // In real implementation, this would emergency withdraw from all protocols
    // potentially at a loss due to slippage
    Ok(())
}

// Account structs
#[derive(Accounts)]
pub struct InitializeStrategyVault<'info> {
    #[account(
        init,
        payer = authority,
        space = 8 + 32 + 1 + 2 + 8 + 8 + 2 + 2 + 8 + 1 + 1 + 1,
        seeds = [b"strategy_vault", authority.key().as_ref()],
        bump
    )]
    pub vault: Account<'info, StrategyVault>,
    #[account(mut)]
    pub authority: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct AddProtocolIntegration<'info> {
    #[account(mut, has_one = authority)]
    pub vault: Account<'info, StrategyVault>,
    #[account(
        init,
        payer = authority,
        space = 8 + 32 + 1 + 32 + 2 + 1 + 8 + 8 + 8
    )]
    pub integration: Account<'info, ProtocolIntegration>,
    pub authority: Signer<'info>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct DepositFunds<'info> {
    #[account(mut)]
    pub vault: Account<'info, StrategyVault>,
    #[account(
        init_if_needed,
        payer = user,
        space = 8 + 32 + 32 + 8 + 8 + 8
    )]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(mut)]
    pub vault_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct HarvestRewards<'info> {
    #[account(mut)]
    pub vault: Account<'info, StrategyVault>,
    #[account(mut)]
    pub integration: Account<'info, ProtocolIntegration>,
}

#[derive(Accounts)]
pub struct RebalancePortfolio<'info> {
    #[account(mut, has_one = authority)]
    pub vault: Account<'info, StrategyVault>,
    pub authority: Signer<'info>,
}

#[derive(Accounts)]
pub struct WithdrawFunds<'info> {
    #[account(mut)]
    pub vault: Account<'info, StrategyVault>,
    #[account(mut, has_one = user)]
    pub user_position: Account<'info, UserPosition>,
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(mut)]
    pub vault_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
}

#[derive(Accounts)]
pub struct EmergencyWithdraw<'info> {
    #[account(mut, has_one = authority)]
    pub vault: Account<'info, StrategyVault>,
    #[account(mut, has_one = user)]
    pub user_position: Account<'info, UserPosition>,
    pub authority: Signer<'info>,
    #[account(mut)]
    pub user: Signer<'info>,
    #[account(mut)]
    pub vault_token_account: Account<'info, TokenAccount>,
    #[account(mut)]
    pub user_token_account: Account<'info, TokenAccount>,
    pub token_program: Program<'info, Token>,
}

// Account structures
#[account]
pub struct StrategyVault {
    pub authority: Pubkey,
    pub strategy_type: StrategyType,
    pub max_slippage: u16,
    pub total_value_locked: u64,
    pub total_shares: u64,
    pub performance_fee: u16,
    pub management_fee: u16,
    pub last_fee_collection: i64,
    pub is_active: bool,
    pub total_protocols: u8,
    pub bump: u8,
}

#[account]
pub struct ProtocolIntegration {
    pub vault: Pubkey,
    pub protocol: ProtocolType,
    pub protocol_address: Pubkey,
    pub weight: u16,
    pub is_active: bool,
    pub total_deposited: u64,
    pub total_earned: u64,
    pub last_harvest: i64,
}

#[account]
pub struct UserPosition {
    pub user: Pubkey,
    pub vault: Pubkey,
    pub amount: u64,
    pub shares: u64,
    pub deposited_at: i64,
}

// Enums
#[derive(AnchorSerialize, AnchorDeserialize, Clone, PartialEq, Eq)]
pub enum StrategyType {
    Conservative,
    Balanced,
    Aggressive,
    YieldFarming,
    LiquidityProvision,
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, PartialEq, Eq)]
pub enum ProtocolType {
    Raydium,
    Orca,
    Serum,
    Mango,
    Solend,
    Jupiter,
    Meteora,
    Aldrin,
}

// Events
#[event]
pub struct ProtocolAdded {
    pub vault: Pubkey,
    pub protocol: ProtocolType,
    pub protocol_address: Pubkey,
    pub weight: u16,
}

#[event]
pub struct FundsDeposited {
    pub user: Pubkey,
    pub amount: u64,
    pub shares: u64,
    pub total_value_locked: u64,
}

#[event]
pub struct RewardsHarvested {
    pub protocol: ProtocolType,
    pub amount: u64,
    pub total_earned: u64,
}

#[event]
pub struct PortfolioRebalanced {
    pub vault: Pubkey,
    pub timestamp: i64,
}

#[event]
pub struct FundsWithdrawn {
    pub user: Pubkey,
    pub shares: u64,
    pub amount: u64,
    pub fees: u64,
}

#[event]
pub struct EmergencyWithdrawal {
    pub user: Pubkey,
    pub amount: u64,
}

// Error codes
#[error_code]
pub enum ErrorCode {
    #[msg("Vault is inactive")]
    VaultInactive,
    #[msg("Protocol is inactive")]
    ProtocolInactive,
    #[msg("Invalid weight")]
    InvalidWeight,
    #[msg("Invalid amount")]
    InvalidAmount,
    #[msg("Insufficient shares")]
    InsufficientShares,
    #[msg("Unauthorized")]
    Unauthorized,
    #[msg("Slippage exceeded")]
    SlippageExceeded,
    #[msg("Protocol integration not found")]
    ProtocolIntegrationNotFound,
}
